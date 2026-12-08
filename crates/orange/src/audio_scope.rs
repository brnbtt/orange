//! Which sounds the host's audio capture records.
//!
//! Windows process loopback can keep one process tree or leave one out, never
//! several. Sharing a window keeps the window's own process tree, so nothing
//! else on the machine reaches the stream. Sharing the whole screen records
//! everything, and its one exclusion goes to whatever would do the most harm
//! if viewers heard it.
//!
//! That is Discord whenever it is running. People share their screen to the
//! same friends who are in their voice call, so recording Discord sent every
//! friend their own voice back a moment later. Otherwise the slot goes to the
//! Orange client, whose chimes are meant for the host and not for the people
//! watching. While Discord holds the slot those chimes do reach the stream; that
//! is the lesser leak, and the only alternative is recording every other
//! application separately and mixing them.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

/// Discord's executables in each release channel. Its voice engine runs in a
/// child of the first process, so leaving that process tree out drops voice,
/// soundboard and notification sounds together.
const VOICE_CHAT: &[&str] = &[
    "Discord.exe",
    "DiscordPTB.exe",
    "DiscordCanary.exe",
    "DiscordDevelopment.exe",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AudioScope {
    /// Everything the machine plays.
    Everything,
    /// Everything except this process and the processes it started.
    Excluding(u32),
    /// Only this process and the processes it started.
    Only(u32),
}

impl AudioScope {
    /// The scope for whole-screen sharing. `ui_pid` is the Orange client that
    /// started this host, when there is one.
    pub(crate) fn desktop(ui_pid: Option<u32>) -> Self {
        desktop_scope(voice_chat_process(), ui_pid)
    }

    /// `wasapi2src`'s `loopback-mode` and `loopback-target-pid`, or `None` to
    /// record the whole output device.
    pub(crate) fn loopback(self) -> Option<(&'static str, u32)> {
        match self {
            Self::Everything => None,
            Self::Excluding(pid) => Some(("exclude-process-tree", pid)),
            Self::Only(pid) => Some(("include-process-tree", pid)),
        }
    }
}

fn desktop_scope(voice_chat: Option<u32>, ui_pid: Option<u32>) -> AudioScope {
    voice_chat
        .or(ui_pid)
        .map_or(AudioScope::Everything, AudioScope::Excluding)
}

#[derive(Debug, Clone)]
struct Process {
    pid: u32,
    parent: u32,
    executable: String,
}

/// The root of the running Discord process tree, if there is one.
fn voice_chat_process() -> Option<u32> {
    voice_chat_root(&running_processes())
}

/// The first voice-chat process whose parent is not itself a voice-chat process.
/// Earlier channels in `VOICE_CHAT` win when more than one is running.
fn voice_chat_root(processes: &[Process]) -> Option<u32> {
    let is_voice_chat = |executable: &str| {
        VOICE_CHAT
            .iter()
            .position(|name| name.eq_ignore_ascii_case(executable))
    };
    processes
        .iter()
        .filter_map(|process| Some((is_voice_chat(&process.executable)?, process)))
        .filter(|(_, process)| {
            !processes.iter().any(|parent| {
                parent.pid == process.parent && is_voice_chat(&parent.executable).is_some()
            })
        })
        .min_by_key(|(channel, process)| (*channel, process.pid))
        .map(|(_, process)| process.pid)
}

fn running_processes() -> Vec<Process> {
    let mut processes = Vec::new();
    // SAFETY: the snapshot handle is closed below on every path, and the entry
    // is initialised with its own size as Process32FirstW requires.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return processes;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry
                .szExeFile
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(entry.szExeFile.len());
            processes.push(Process {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                executable: String::from_utf16_lossy(&entry.szExeFile[..length]),
            });
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    processes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, executable: &str) -> Process {
        Process {
            pid,
            parent,
            executable: executable.to_string(),
        }
    }

    #[test]
    fn desktop_sharing_leaves_discord_out_before_the_client() {
        // Desktop sharing used to leave out only the Orange client, so the
        // friends in the host's Discord call heard their own voices echoed
        // back through the stream.
        assert_eq!(desktop_scope(Some(40), Some(7)), AudioScope::Excluding(40));
        assert_eq!(desktop_scope(None, Some(7)), AudioScope::Excluding(7));
        assert_eq!(desktop_scope(None, None), AudioScope::Everything);
    }

    #[test]
    fn the_discord_tree_is_found_from_its_root_process() {
        // Discord runs one root process and several children; the voice engine
        // lives in a child, so only the root's tree covers it.
        let processes = [
            process(4, 0, "System"),
            process(900, 1, "explorer.exe"),
            process(1200, 1100, "Update.exe"),
            process(1300, 1200, "Discord.exe"),
            process(1310, 1300, "Discord.exe"),
            process(1320, 1300, "discord.exe"),
            process(2000, 900, "chrome.exe"),
        ];
        assert_eq!(voice_chat_root(&processes), Some(1300));
    }

    #[test]
    fn stable_discord_wins_over_other_channels_and_absence_is_none() {
        let processes = [
            process(50, 1, "DiscordPTB.exe"),
            process(51, 50, "DiscordPTB.exe"),
            process(80, 1, "Discord.exe"),
        ];
        assert_eq!(voice_chat_root(&processes), Some(80));
        assert_eq!(voice_chat_root(&processes[..2]), Some(50));
        assert_eq!(
            voice_chat_root(&[process(10, 1, "Spotify.exe")]),
            None,
            "no Discord process means nothing to leave out"
        );
    }

    #[test]
    fn scopes_map_to_wasapi_loopback_settings() {
        assert_eq!(AudioScope::Everything.loopback(), None);
        assert_eq!(
            AudioScope::Excluding(7).loopback(),
            Some(("exclude-process-tree", 7))
        );
        assert_eq!(
            AudioScope::Only(42).loopback(),
            Some(("include-process-tree", 42))
        );
    }
}
