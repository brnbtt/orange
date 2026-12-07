use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{Client, Url};
use std::{io::Cursor, sync::OnceLock, time::Duration};
use tokio::sync::Semaphore;

use super::Identity;
use crate::protocol::{HOST_PORTRAIT_SIDE, WATCH_AVATAR_SIDE};

/// Discord's 128 px PNG of a detailed avatar can pass 64 KiB.
const MAX_BODY_BYTES: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);
static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
static DOWNLOADS: Semaphore = Semaphore::const_new(4);
static PENDING: Semaphore = Semaphore::const_new(16);

/// Normalized portrait pixels, base64 straight RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Portrait {
    /// `WATCH_AVATAR_SIDE` square, for every roster entry.
    pub(crate) small: String,
    /// `HOST_PORTRAIT_SIDE` square, when the source had that much detail.
    pub(crate) large: Option<String>,
}

pub(super) fn discord_url(identity: &Identity) -> Option<Url> {
    let url = Url::parse(identity.avatar_url.as_deref()?).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("cdn.discordapp.com")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query() != Some("size=64")
    {
        return None;
    }
    let mut path = url.path_segments()?;
    let hash = match (path.next(), path.next(), path.next(), path.next()) {
        (Some("avatars"), Some(id), Some(file), None)
            if id == identity.id
                && (1..=20).contains(&id.len())
                && id.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            file.strip_suffix(".png")?
        }
        _ => return None,
    };
    let hash = hash.strip_prefix("a_").unwrap_or(hash);
    (hash.len() == 32 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(url)
}

/// The host's portrait is drawn larger than a co-viewer's, so ask Discord for
/// more pixels than the 64 the session's URL names.
pub(super) fn host_portrait_url(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_query(Some("size=128"));
    url
}

pub(super) async fn fetch(url: Url) -> Option<Portrait> {
    fetch_with_download(url, |url| async move {
        let client = CLIENT.get_or_init(|| client(true)).as_ref()?;
        download(client, url).await
    })
    .await
}

pub(super) async fn fetch_with_download<F, Fut>(url: Url, download: F) -> Option<Portrait>
where
    F: FnOnce(Url) -> Fut,
    Fut: std::future::Future<Output = Option<Vec<u8>>>,
{
    let _pending = PENDING.try_acquire().ok()?;
    let (permit, bytes) = tokio::time::timeout(TIMEOUT, async {
        let permit = DOWNLOADS.acquire().await.ok()?;
        let bytes = download(url).await?;
        Some((permit, bytes))
    })
    .await
    .ok()??;
    // A revoke can drop the future while decoding. Keep the concurrency permit
    // with the bounded decoder until it finishes, even in that case.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        normalize(bytes)
    })
    .await
    .ok()?
}

fn client(https_only: bool) -> Option<Client> {
    Client::builder()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(1))
        .timeout(TIMEOUT)
        .build()
        .ok()
}

async fn download(client: &Client, url: Url) -> Option<Vec<u8>> {
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > MAX_BODY_BYTES as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BODY_BYTES - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

fn normalize(bytes: Vec<u8>) -> Option<Portrait> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(128);
    limits.max_image_height = Some(128);
    limits.max_alloc = Some(1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.into_rgba8();
    let square = |side: usize, filter| {
        let side = side as u32;
        STANDARD.encode(image::imageops::resize(&rgba, side, side, filter).as_raw())
    };
    let detailed = rgba.width().min(rgba.height()) as usize >= HOST_PORTRAIT_SIDE;
    Some(Portrait {
        small: square(WATCH_AVATAR_SIDE, image::imageops::FilterType::Triangle),
        large: detailed.then(|| square(HOST_PORTRAIT_SIDE, image::imageops::FilterType::Lanczos3)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn portrait(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let pixels = [12, 208, 77, 255].repeat((width * height) as usize);
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    #[test]
    fn only_a_canonical_discord_avatar_for_the_authenticated_account_is_eligible() {
        let valid =
            "https://cdn.discordapp.com/avatars/123/a_0123456789abcdef0123456789abcdef.png?size=64";
        let mut identity = Identity {
            id: "123".into(),
            name: "Ana".into(),
            avatar_url: Some(valid.into()),
        };
        assert_eq!(discord_url(&identity).unwrap().as_str(), valid);
        for invalid in [
            valid.replace("https:", "http:"),
            valid.replace("cdn.discordapp.com", "cdn.discordapp.com.example.test"),
            valid.replace("cdn.discordapp.com", "cdn.discordapp.com:444"),
            valid.replace("cdn.discordapp.com", "name@cdn.discordapp.com"),
            valid.replace("/123/", "/456/"),
            valid.replace(".png", ".gif"),
            valid.replace("size=64", "size=4096"),
        ] {
            identity.avatar_url = Some(invalid);
            assert!(discord_url(&identity).is_none());
        }
    }

    #[test]
    fn portrait_pixels_are_normalized_and_oversized_or_invalid_pngs_fall_back() {
        let encoded = normalize(portrait(64, 48)).unwrap();
        let pixels = crate::decode_watch_avatar(&encoded.small).unwrap();
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [12, 208, 77, 255]));
        // Discord's 64 px image has no detail to add at 96 px.
        assert!(encoded.large.is_none());
        assert!(normalize(portrait(129, 64)).is_none());
        assert!(normalize(b"not a png".to_vec()).is_none());
    }

    #[test]
    fn a_host_portrait_keeps_enough_pixels_for_a_high_dpi_joining_screen() {
        // The joining screen drew a 24 px portrait 112 px wide at 200%.
        let host = discord_url(&Identity {
            id: "123".into(),
            name: "Ana".into(),
            avatar_url: Some(
                "https://cdn.discordapp.com/avatars/123/0123456789abcdef0123456789abcdef.png?size=64"
                    .into(),
            ),
        })
        .unwrap();
        assert_eq!(host_portrait_url(&host).query(), Some("size=128"));
        let encoded = normalize(portrait(128, 128)).unwrap();
        assert!(crate::decode_watch_avatar(&encoded.small).is_some());
        let large = crate::decode_host_portrait(encoded.large.as_deref().unwrap()).unwrap();
        assert!(large
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [12, 208, 77, 255]));
    }

    #[tokio::test]
    async fn avatar_download_does_not_follow_redirects_or_read_oversized_bodies() {
        use axum::{
            body::Body,
            response::{Redirect, Response},
            routing::get,
            Router,
        };

        let app = Router::new()
            .route("/portrait", get(|| async { portrait(64, 64) }))
            .route(
                "/redirect",
                get(|| async { Redirect::temporary("/portrait") }),
            )
            .route("/long", get(|| async { vec![0_u8; MAX_BODY_BYTES + 1] }))
            .route(
                "/streamed",
                get(|| async {
                    let chunks = futures_util::stream::iter([
                        Ok::<_, std::io::Error>(vec![0_u8; MAX_BODY_BYTES]),
                        Ok(vec![0]),
                    ]);
                    Response::new(Body::from_stream(chunks))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = client(false).unwrap();
        for bad in ["redirect", "long", "streamed"] {
            assert!(
                download(&client, Url::parse(&format!("{origin}/{bad}")).unwrap())
                    .await
                    .is_none()
            );
        }
        let bytes = download(&client, Url::parse(&format!("{origin}/portrait")).unwrap())
            .await
            .unwrap();
        assert!(normalize(bytes).is_some());
        server.abort();
    }
}
