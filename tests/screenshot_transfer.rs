//! Screenshot transfer: compression, chunked encrypted transfer with progress on
//! both sides, byte-exact arrival and decoding at the original size.

mod common;

use std::sync::Arc;

use lancc::imaging;
use lancc::protocol::{CHUNK, MsgKind, WireMessage};
use lancc::transport::{NodeEvent, SendTarget};

use common::{start_node, wait_for};

#[test]
fn full_hd_screenshot_arrives_intact_with_progress() {
    let a = start_node("Sender");
    let b = start_node("Receiver");

    let mut shot = imaging::sample_screenshot(1920, 1080, 42);
    // A photo-like wallpaper area so the file is big enough to need many chunks.
    let mut s: u32 = 99;
    for y in 600..1000 {
        for x in 1200..1800 {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            shot.put_pixel(x, y, image::Rgba([s as u8, (s >> 8) as u8, (s >> 16) as u8, 255]));
        }
    }
    let prepared = imaging::prepare(&shot).expect("compress");
    assert!(prepared.bytes.len() < 1920 * 1080 * 4 / 4, "screenshot should compress well");
    let total = prepared.bytes.len() as u64;
    assert!(total as usize > CHUNK, "test needs several chunks");

    let msg = WireMessage {
        msg_id: "img-1".into(),
        kind: MsgKind::Image,
        text: "Here's the error dialog".into(),
        sent_at: lancc::now_ms(),
        image_mime: Some(prepared.mime.into()),
        image_w: prepared.width,
        image_h: prepared.height,
        body_len: total,
        reply_to: None,
        group_id: None,
        file_name: None,
        edit_of: None,
    };
    a.node.send(
        SendTarget { device_id: b.identity.device_id.clone(), addr: b.addr },
        msg,
        Arc::new(prepared.bytes.clone()),
    );

    // Receiver: started -> progress ... -> complete message.
    let started_total = wait_for(&b.rx, 15, |e| match e {
        NodeEvent::IncomingStarted { msg_id, total, .. } if msg_id == "img-1" => Some(*total),
        _ => None,
    });
    assert_eq!(started_total, total);
    let mut last = 0;
    let (msg, body) = wait_for(&b.rx, 20, |e| match e {
        NodeEvent::IncomingProgress { received, .. } => {
            assert!(*received >= last, "progress must not go backwards");
            last = *received;
            None
        }
        NodeEvent::Incoming { msg, body, .. } => Some((msg.clone(), body.clone())),
        _ => None,
    });
    assert_eq!(last, total, "progress reaches 100%");
    assert_eq!(body, prepared.bytes, "bytes arrive unchanged");
    assert_eq!(msg.text, "Here's the error dialog");
    assert_eq!((msg.image_w, msg.image_h), (1920, 1080));
    let decoded = imaging::decode(&body).expect("decodes");
    assert_eq!((decoded.width(), decoded.height()), (1920, 1080));
    assert_eq!(decoded.get_pixel(5, 5), shot.get_pixel(5, 5), "lossless for a typical screenshot");

    // Sender: progress up to 100%, then Delivered.
    let mut last_sent = 0;
    let result = wait_for(&a.rx, 20, |e| match e {
        NodeEvent::SendProgress { sent, total: t, .. } => {
            assert_eq!(*t, total);
            assert!(*sent <= total && *sent >= last_sent, "progress only moves forward");
            last_sent = *sent;
            None
        }
        NodeEvent::SendDone { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    // Progress is reported at most ~10 times a second, and always at 100%.
    assert_eq!(last_sent, total, "progress reaches 100%");
    assert!(total as usize > CHUNK);
}

#[test]
fn oversized_screens_are_scaled_and_photos_fall_back_to_jpeg() {
    // A 3-monitor capture is scaled to the maximum side.
    let wide = imaging::sample_screenshot(7680, 1440, 3);
    let p = imaging::prepare(&wide).unwrap();
    assert_eq!(p.width, imaging::MAX_SIDE);
    assert_eq!(p.height, 720);

    // Noisy, photo-like content that doesn't compress as PNG switches to JPEG.
    let mut noisy = image::RgbaImage::new(1600, 1200);
    let mut s: u32 = 1;
    for px in noisy.pixels_mut() {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        *px = image::Rgba([s as u8, (s >> 8) as u8, (s >> 16) as u8, 255]);
    }
    let p = imaging::prepare(&noisy).unwrap();
    assert_eq!(p.mime, "image/jpeg");
    assert!(p.bytes.len() < imaging::PNG_LIMIT * 2);
}
