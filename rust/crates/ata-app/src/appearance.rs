use gtk4::{gdk, glib, prelude::*};
use libadwaita as adw;

const CAT: &[u8] =
    include_bytes!("../../../../packaging/gnome-extension/koe@silverkurali.org/companions/koe.png");

pub(crate) fn mascot_texture() -> gdk::Texture {
    // Decode once for all app surfaces. The Shell also uses this asset directly.
    thread_local! {
        static TEXTURE: gdk::Texture = gdk::Texture::from_bytes(
            &glib::Bytes::from_static(CAT)
        ).expect("bundled Koe artwork");
    }
    TEXTURE.with(Clone::clone)
}

pub(crate) fn mascot(size: i32) -> gtk4::Image {
    gtk4::Image::builder()
        .paintable(&mascot_texture())
        .pixel_size(size)
        .accessible_role(gtk4::AccessibleRole::Presentation)
        .build()
}

pub(crate) fn style(window: &adw::ApplicationWindow) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_string(include_str!("koe.css"));
    gtk4::style_context_add_provider_for_display(
        &gtk4::prelude::WidgetExt::display(window),
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    window.add_css_class("koe");
    let manager = adw::StyleManager::default();
    let weak = window.downgrade();
    let refresh = move |style: &adw::StyleManager| {
        if let Some(window) = weak.upgrade() {
            for (class, on) in [
                ("night", style.is_dark()),
                ("contrast", style.is_high_contrast()),
            ] {
                if on {
                    window.add_css_class(class);
                } else {
                    window.remove_css_class(class);
                }
            }
        }
    };
    refresh(&manager);
    manager.connect_dark_notify(refresh.clone());
    manager.connect_high_contrast_notify(refresh);
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_illustration_is_an_rgba_png_with_enough_detail_for_hidpi() {
        let bytes = super::CAT;
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        for side in [16, 20] {
            assert!(u32::from_be_bytes(bytes[side..side + 4].try_into().unwrap()) >= 512);
        }
        assert_eq!(bytes[25], 6, "expected color with transparency");
    }
}
