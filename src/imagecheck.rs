//! Picture fingerprints and nudity detectors for the image guard (Python `imagecheck.py`).
//! The local Python models (NudeNet, nsfw-detector) have no Rust build: those settings report that they
//! need the Python bot, and the web APIs (Sightengine, your own HTTP endpoint) work the same.

use std::time::Duration;

use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, RgbImage};
use serde_json::Value;

pub const SIGHTENGINE: &str = "https://api.sightengine.com/1.0/check.json";

/// The first frame, as RGB.
pub fn open_image(data: &[u8]) -> anyhow::Result<RgbImage> {
    Ok(image::load_from_memory(data)?.to_rgb8())
}

/// Pillow's `convert("L")`: ITU-R 601-2 luma with its fixed-point rounding.
fn luma(img: &RgbImage) -> GrayImage {
    GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        let v = (p[0] as u32 * 19595 + p[1] as u32 * 38470 + p[2] as u32 * 7471 + 0x8000) >> 16;
        image::Luma([v.min(255) as u8])
    })
}

/// A 64-bit difference hash as 16 hex digits, like the Python bot's, so both read the same blocklist.
pub fn dhash(img: &RgbImage) -> String {
    let size = 8u32;
    let small = image::imageops::resize(&luma(img), size + 1, size, FilterType::Lanczos3);
    let mut bits: u64 = 0;
    for row in 0..size {
        for col in 0..size {
            let a = small.get_pixel(col, row).0[0];
            let b = small.get_pixel(col + 1, row).0[0];
            bits = (bits << 1) | u64::from(a > b);
        }
    }
    format!("{bits:016x}")
}

pub fn dhash_bytes(data: &[u8]) -> anyhow::Result<String> {
    Ok(dhash(&open_image(data)?))
}

fn jpeg(img: &RgbImage) -> anyhow::Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&DynamicImage::ImageRgb8(img.clone()))?;
    Ok(out.into_inner())
}

/// Why a detector can't run: a key or setting is missing. The message says how to fix it.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unavailable(pub String);

fn get<'a>(cfg: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(cfg, |n, k| n.get(k))
}
fn gs(cfg: &Value, path: &str, default: &str) -> String {
    get(cfg, path).and_then(Value::as_str).unwrap_or(default).to_string()
}

async fn post(
    url: &str,
    img: &RgbImage,
    fields: &[(&str, String)],
    headers: &[(String, String)],
) -> anyhow::Result<Value> {
    let boundary = format!("{:032x}", rand::random::<u128>());
    let mut body = Vec::new();
    for (k, v) in fields {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes());
    }
    body.extend(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"media\"; filename=\"image.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n")
            .as_bytes(),
    );
    body.extend(jpeg(img)?);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    let client = vector_sdk::net::build_http_client(Duration::from_secs(20)).map_err(|e| anyhow::anyhow!(e))?;
    let mut req = client
        .post(url)
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .header("User-Agent", "Vectiq image guard")
        .body(body);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let text =
        req.send().await.map_err(|e| anyhow::anyhow!("{e}"))?.text().await.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(if text.trim().is_empty() { Value::Object(Default::default()) } else { serde_json::from_str(&text)? })
}

/// Turn a picture into (unsafe score 0..1, label). `env` looks up API keys.
pub async fn score(
    cfg: &Value,
    img: &RgbImage,
    env: &(dyn Fn(&str) -> String + Send + Sync),
) -> anyhow::Result<(f64, String)> {
    let name = gs(cfg, "detector", "off");
    match name.as_str() {
        "off" => Ok((0.0, "off".into())),
        "nudenet" | "nsfw-detector" => {
            Err(Unavailable(format!("the {name} detector runs only in the Python bot; use sightengine or http here"))
                .into())
        }
        "sightengine" => {
            let user = env(&gs(cfg, "sightengine.user_env", "SIGHTENGINE_USER"));
            let secret = env(&gs(cfg, "sightengine.secret_env", "SIGHTENGINE_SECRET"));
            if user.is_empty() || secret.is_empty() {
                return Err(
                    Unavailable("Sightengine needs SIGHTENGINE_USER and SIGHTENGINE_SECRET in .env".into()).into()
                );
            }
            let fields =
                [("models", gs(cfg, "sightengine.models", "nudity-2.1")), ("api_user", user), ("api_secret", secret)];
            let out = post(SIGHTENGINE, img, &fields, &[]).await?;
            if out.get("status").and_then(Value::as_str) != Some("success") {
                let msg =
                    out.pointer("/error/message").and_then(Value::as_str).unwrap_or("Sightengine refused the picture");
                anyhow::bail!("{msg}");
            }
            let nudity = out.get("nudity").cloned().unwrap_or(Value::Null);
            let mut keys = vec!["sexual_activity", "sexual_display", "erotica"];
            if get(cfg, "sightengine.strict").and_then(Value::as_bool).unwrap_or(false) {
                keys.push("very_suggestive");
            }
            let val = |k: &str| nudity.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let mut label = keys[0];
            for k in &keys {
                if val(k) > val(label) {
                    label = k;
                }
            }
            Ok((val(label), label.to_string()))
        }
        "http" => {
            let url = gs(cfg, "http.url", "");
            if url.is_empty() {
                return Err(Unavailable("set imageguard.http.url to your API".into()).into());
            }
            let (header, header_env) = (gs(cfg, "http.header", ""), gs(cfg, "http.header_env", ""));
            let headers =
                if !header.is_empty() && !header_env.is_empty() { vec![(header, env(&header_env))] } else { vec![] };
            let field = gs(cfg, "http.score_field", "score");
            let out = post(&url, img, &[], &headers).await?;
            let mut node = &out;
            for part in field.split('.') {
                node = node.get(part).unwrap_or(&Value::Null);
            }
            Ok((node.as_f64().unwrap_or(0.0), field))
        }
        _ => Ok((0.0, "off".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_close_for_copies() {
        let img = RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8]));
        let h = dhash(&img);
        assert_eq!(h.len(), 16);
        let big = image::imageops::resize(&img, 128, 96, FilterType::Triangle);
        assert!(crate::stores::safety::hamming(&h, &dhash(&big)) <= 6);
    }
}
