//! Image readback shared by the desktop and browser backends.
//!
//! Both backends forward screenshots to the model, and both must bound
//! them: a screenshot flood drowns the conversation, and an unreadable
//! file must degrade to a placeholder instead of failing the call. The
//! caps, the placeholder wording, the MIME decision and the single-file
//! read-back decision live here so the two backends cannot drift apart.

use std::path::Path;

use serde_json::{json, Value};

/// Screenshots forwarded per call. Harvested files can be large, so the
/// count stays small.
pub const MAX_IMAGES_PER_CALL: usize = 4;
/// Largest single screenshot read back into the model context, in bytes.
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Placeholder for screenshots beyond the per-call count.
pub fn over_limit_note(max_images: usize) -> String {
    format!("[screenshot omitted: at most {max_images} images are forwarded per call]")
}

/// Placeholder for a screenshot past the single-file size cap.
pub fn oversize_note(raw_path: &str) -> String {
    format!("[screenshot omitted: {raw_path} exceeds {MAX_IMAGE_BYTES} bytes]")
}

/// Placeholder for a screenshot whose file cannot be read back.
pub fn unreadable_note(raw_path: &str) -> String {
    format!("[screenshot not readable: {raw_path}]")
}

/// MIME type for a screenshot path, or `None` when the extension is not a
/// supported image.
pub fn mime_for(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None,
    }
}

/// Outcome of reading back one harvested screenshot file.
#[derive(Debug)]
pub enum ImageAttachment {
    /// A model-visible image block with base64 data and MIME type.
    Block(Value),
    /// A model-visible text block explaining why no image is attached.
    Note(String),
    /// Nothing to attach: unsupported extension, silently skipped.
    Skip,
}

/// Read one harvested screenshot into a model-visible attachment. Missing
/// or oversize files become placeholder text, never errors: a screenshot
/// that cannot be attached must not fail the whole call.
pub fn read_attachment(raw_path: &str, local: &Path) -> ImageAttachment {
    let bytes = match std::fs::read(local) {
        Ok(bytes) => bytes,
        Err(_) => return ImageAttachment::Note(unreadable_note(raw_path)),
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return ImageAttachment::Note(oversize_note(raw_path));
    }
    let Some(mime) = mime_for(local) else {
        return ImageAttachment::Skip;
    };
    ImageAttachment::Block(json!({
        "type": "image",
        "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes),
        "mimeType": mime,
    }))
}

/// Fold one driver result's content blocks, keeping non-image blocks
/// verbatim and capping image blocks at the per-call count. A text-only
/// configuration replaces every image with a placeholder instead.
pub fn cap_result_images(result: &Value, text_only: bool, max_images: usize) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::new();
    let mut images = 0usize;
    let Some(items) = result.get("content").and_then(Value::as_array) else {
        return blocks;
    };
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("image") => {
                if text_only {
                    blocks.push(json!({
                        "type": "text",
                        "text": "[screenshot omitted: text-only observations are configured]",
                    }));
                    continue;
                }
                if images >= max_images {
                    blocks.push(json!({
                        "type": "text",
                        "text": over_limit_note(max_images),
                    }));
                    continue;
                }
                images += 1;
                blocks.push(item.clone());
            }
            _ => blocks.push(item.clone()),
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_follows_the_supported_extensions() {
        assert_eq!(mime_for(Path::new("/tmp/a.png")), Some("image/png"));
        assert_eq!(mime_for(Path::new("/tmp/a.JPG")), Some("image/jpeg"));
        assert_eq!(mime_for(Path::new("/tmp/a.webp")), Some("image/webp"));
        assert_eq!(mime_for(Path::new("/tmp/a.gif")), Some("image/gif"));
        assert_eq!(mime_for(Path::new("/tmp/a.pdf")), None);
        assert_eq!(mime_for(Path::new("a.png")), Some("image/png"));
    }

    #[test]
    fn a_missing_file_becomes_a_placeholder() {
        let attachment = read_attachment("C:/shots/x.png", Path::new("/nonexistent-dir/x.png"));
        match attachment {
            ImageAttachment::Note(text) => assert!(text.contains("not readable"), "{text}"),
            other => panic!("expected a note, got {other:?}"),
        }
    }

    #[test]
    fn an_unsupported_extension_is_skipped() {
        let dir = std::env::temp_dir().join(format!("wf-image-skip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("report.pdf");
        std::fs::write(&file, b"%PDF-").expect("temp file");
        let attachment = read_attachment(&file.display().to_string(), &file);
        assert!(matches!(attachment, ImageAttachment::Skip));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_readable_image_is_encoded_with_its_mime() {
        let dir = std::env::temp_dir().join(format!("wf-image-ok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("shot.png");
        std::fs::write(&file, b"\x89PNG bytes").expect("temp file");
        let attachment = read_attachment(&file.display().to_string(), &file);
        match attachment {
            ImageAttachment::Block(block) => {
                assert_eq!(
                    block.get("mimeType").and_then(Value::as_str),
                    Some("image/png")
                );
                assert!(block.get("data").and_then(Value::as_str).is_some());
            }
            other => panic!("expected an image block, got {other:?}"),
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn driver_images_are_capped_with_a_placeholder() {
        let result = json!({
            "content": [
                { "type": "text", "text": "clicked" },
                { "type": "image", "data": "1" },
                { "type": "image", "data": "2" },
                { "type": "image", "data": "3" },
                { "type": "image", "data": "4" },
                { "type": "image", "data": "5" },
            ],
        });
        let blocks = cap_result_images(&result, false, MAX_IMAGES_PER_CALL);
        let images = blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("image"))
            .count();
        assert_eq!(images, MAX_IMAGES_PER_CALL);
        let notes: Vec<&str> = blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .filter(|text| text.contains("images are forwarded"))
            .collect();
        assert_eq!(notes.len(), 1, "{blocks:?}");
    }

    #[test]
    fn text_only_replaces_every_image_with_a_placeholder() {
        let result = json!({
            "content": [
                { "type": "text", "text": "clicked" },
                { "type": "image", "data": "1" },
            ],
        });
        let blocks = cap_result_images(&result, true, MAX_IMAGES_PER_CALL);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[1]
            .get("text")
            .and_then(Value::as_str)
            .expect("placeholder text")
            .contains("text-only"));
    }

    #[test]
    fn non_image_blocks_pass_through_verbatim() {
        let result = json!({
            "content": [
                { "type": "text", "text": "before" },
                { "type": "resource_link", "uri": "file:///x" },
                { "type": "text", "text": "after" },
            ],
        });
        let blocks = cap_result_images(&result, false, MAX_IMAGES_PER_CALL);
        assert_eq!(blocks.len(), 3);
        assert_eq!(
            blocks[1].get("uri").and_then(Value::as_str),
            Some("file:///x")
        );
    }
}
