use ata_wayland::clipboard_write;
use gtk4::{gdk, prelude::*};

pub(crate) fn copy_text_to_clipboard(text: &str, tokio_handle: &tokio::runtime::Handle) {
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(text);
    }
    let owned = text.to_string();
    tokio_handle.spawn(async move {
        let _ = clipboard_write(&owned).await;
    });
}
