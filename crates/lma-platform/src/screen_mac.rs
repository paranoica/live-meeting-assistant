use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGEvent, CGImage, CGImageAlphaInfo,
    CGMainDisplayID, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
    kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};

use super::Frame;

const WAIT: Duration = Duration::from_secs(10);

pub fn allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

pub fn ask_permission() -> bool {
    CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess()
}

fn reason(error: *mut NSError) -> anyhow::Error {
    match unsafe { error.as_ref() } {
        Some(e) => anyhow::anyhow!("ScreenCaptureKit: {}", e.localizedDescription()),
        None => anyhow::anyhow!("ScreenCaptureKit gave nothing back"),
    }
}

fn contains(r: CGRect, p: CGPoint) -> bool {
    p.x >= r.origin.x
        && p.y >= r.origin.y
        && p.x < r.origin.x + r.size.width
        && p.y < r.origin.y + r.size.height
}

fn display_in_use(content: &SCShareableContent) -> Option<Retained<SCDisplay>> {
    let displays = unsafe { content.displays() };
    let at = CGEvent::location(CGEvent::new(None).as_deref());
    let main = CGMainDisplayID();
    displays
        .iter()
        .find(|d| contains(unsafe { d.frame() }, at))
        .or_else(|| displays.iter().find(|d| unsafe { d.displayID() } == main))
        .or_else(|| displays.firstObject())
}

fn pixels(image: &CGImage, origin: CGPoint) -> anyhow::Result<Frame> {
    let (w, h) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    anyhow::ensure!(w > 0 && h > 0, "the screen came back empty");
    let mut rgba = vec![0u8; w * h * 4];
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .context("no sRGB colour space")?;
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::NoneSkipLast.0,
        )
    }
    .context("no bitmap for the screen")?;
    let whole = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize { width: w as f64, height: h as f64 },
    };
    CGContext::draw_image(Some(&context), whole, Some(image));
    drop(context);
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok(Frame {
        left: origin.x as i32,
        top: origin.y as i32,
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn shoot(
    content: &SCShareableContent,
    tx: mpsc::Sender<anyhow::Result<Frame>>,
) -> anyhow::Result<()> {
    let display = display_in_use(content).context("no display to capture")?;
    let origin = unsafe { display.frame() }.origin;
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::new(),
        )
    };
    let config = unsafe { SCStreamConfiguration::new() };
    let (size, scale) = unsafe { (filter.contentRect().size, f64::from(filter.pointPixelScale())) };
    unsafe {
        config.setWidth((size.width * scale).round() as usize);
        config.setHeight((size.height * scale).round() as usize);
        config.setShowsCursor(false);
    }
    let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let frame = match unsafe { image.as_ref() } {
            Some(i) => pixels(i, origin),
            None => Err(reason(error)),
        };
        let _ = tx.send(frame);
    });
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&done),
        );
    }
    Ok(())
}

pub fn capture() -> anyhow::Result<Frame> {
    anyhow::ensure!(
        ask_permission(),
        "macOS blocks screen capture: allow it in System Settings > Privacy & Security > Screen & System Audio Recording, then restart the app"
    );
    let (tx, rx) = mpsc::channel();
    let listed = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        let started = match unsafe { content.as_ref() } {
            Some(c) => shoot(c, tx.clone()),
            None => Err(reason(error)),
        };
        if let Err(e) = started {
            let _ = tx.send(Err(e));
        }
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&listed) };
    rx.recv_timeout(WAIT).context("macOS did not return the screen in time")?
}
