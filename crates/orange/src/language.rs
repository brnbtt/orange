//! Which language the viewer window speaks.
//!
//! The desktop client owns the choice and hands it to `orange watch`; its
//! rules are in `orange-client/src/i18n.rs` and this follows them. Run from a
//! command line there is no client to ask, so Windows decides.

/// The languages the client ships, by the same tags it saves them under.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Language {
    #[default]
    En,
    PtBr,
}

impl Language {
    /// The language asked for, or the Windows one when that is missing or not
    /// one we have. Never an error: a stream in the wrong language is better
    /// than one that will not open.
    pub(crate) fn choose(requested: Option<&str>) -> Self {
        requested
            .and_then(Self::from_tag)
            .unwrap_or_else(Self::detect)
    }

    pub(crate) fn detect() -> Self {
        Self::from_windows_name(&windows_locale_name())
    }

    /// Any English or Portuguese tag, whatever its region.
    fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag.trim().split(['-', '_']).next()?;
        if primary.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else if primary.eq_ignore_ascii_case("pt") {
            Some(Self::PtBr)
        } else {
            None
        }
    }

    /// Portuguese for any Portuguese Windows, English for everything else, as
    /// the client does.
    fn from_windows_name(name: &str) -> Self {
        Self::from_tag(name).unwrap_or_default()
    }
}

fn windows_locale_name() -> String {
    let mut name = [0u16; 85];
    // SAFETY: `name` is a writable UTF-16 buffer. The API writes a
    // NUL-terminated locale name and returns the length including NUL.
    let len = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut name) };
    if len <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&name[..len as usize - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clients_language_wins_over_the_windows_one() {
        // Whatever this machine is set to, both of the tags the client saves
        // must be honoured.
        assert_eq!(Language::choose(Some("en")), Language::En);
        assert_eq!(Language::choose(Some("pt-BR")), Language::PtBr);
        for tag in ["pt", "PT-br", " pt_PT "] {
            assert_eq!(Language::choose(Some(tag)), Language::PtBr, "{tag:?}");
        }
        assert_eq!(Language::choose(Some("en-GB")), Language::En);
    }

    #[test]
    fn a_missing_or_unknown_language_follows_windows_then_english() {
        for requested in [None, Some(""), Some("fr-FR"), Some("ptarmigan"), Some("-")] {
            assert_eq!(
                Language::choose(requested),
                Language::detect(),
                "{requested:?}"
            );
        }
        for (windows, expected) in [
            ("pt-BR", Language::PtBr),
            ("pt-PT", Language::PtBr),
            ("en-US", Language::En),
            ("ja-JP", Language::En),
            ("", Language::En),
        ] {
            assert_eq!(
                Language::from_windows_name(windows),
                expected,
                "{windows:?}"
            );
        }
    }
}
