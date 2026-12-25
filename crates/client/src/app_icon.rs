const ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");
pub(crate) const MARK_PNG: &[u8] = include_bytes!("../assets/app-icon-mark.png");

/// Decodes a modest-size icon for the X11 `_NET_WM_ICON` property.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .ok()
        .map(|image| {
            std::sync::Arc::new(
                image
                    .resize_exact(256, 256, image::imageops::FilterType::Lanczos3)
                    .to_rgba8(),
            )
        })
}

#[cfg(target_os = "macos")]
pub(crate) fn apply_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON_PNG);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    // SAFETY: called on the main thread, which AppKit requires for NSApplication.
    unsafe {
        NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&image));
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn apply_dock_icon() {}

#[cfg(test)]
mod tests {
    use super::{MARK_PNG, window_icon};

    #[test]
    fn embedded_icon_assets_decode() {
        let icon = window_icon().expect("app icon decodes");
        assert_eq!(icon.dimensions(), (256, 256));
        assert_eq!(icon.get_pixel(0, 0)[3], 0);
        let mark = image::load_from_memory_with_format(MARK_PNG, image::ImageFormat::Png)
            .expect("rail mark decodes");
        assert_eq!(mark.width(), 1024);
        assert_eq!(mark.height(), 1024);
    }
}
