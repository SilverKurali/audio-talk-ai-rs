//! The Shell owns the choice. Older or disabled extensions keep the static mascot.
use std::rc::Rc;

use libadwaita as adw;

use gtk4::{gdk, gdk_pixbuf, gio, glib, prelude::*};

use crate::clipboard_bridge::{
    KOE_CLIPBOARD_BRIDGE_BUS_NAME, KOE_CLIPBOARD_BRIDGE_INTERFACE, KOE_CLIPBOARD_BRIDGE_OBJECT_PATH,
};

// First full-body frame in each sheet. Cross-checked against voiceActors.js.
const CAST: [(&str, &str, i32, i32); 6] = [
    ("cat", "KOE 猫", 0, 0),
    ("gemini", "Gemini", 416, 399),
    ("chatgpt", "ChatGPT", 402, 392),
    ("deepseek", "DeepSeek", 409, 403),
    ("claude", "Claude", 416, 398),
    ("grok", "Grok", 420, 400),
];

async fn artwork(id: &str) -> Option<gdk_pixbuf::Pixbuf> {
    let base = format!("/usr/share/gnome-shell/extensions/koe@silverkurali.org/companions/{id}");
    let open = |suffix: &str| {
        gio::File::for_path(format!("{base}.{suffix}")).read_future(glib::Priority::LOW)
    };
    let stream = match open("webp").await {
        Ok(file) => file,
        Err(err) if err.matches(gio::IOErrorEnum::NotFound) => open("png").await.ok()?,
        Err(_) => return None,
    };
    let sheet = gdk_pixbuf::Pixbuf::from_stream_at_scale_future(&stream, 836, 836, true)
        .await
        .ok()?;
    if sheet.width() != 836 || sheet.height() != 836 {
        return None;
    }
    Some(sheet)
}

async fn portrait(id: &str, w: i32, h: i32) -> Option<gdk::Texture> {
    let frame = artwork(id).await?.new_subpixbuf(0, 0, w * 2 / 3, h * 2 / 3);
    Some(gdk::Texture::for_pixbuf(&frame))
}

// Match the hand-drawn keys and measured grid in voiceActors.js. Each page
// chooses an expression from its current state. No idle timer or polling.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuidePose {
    Rest = 0,
    Listen = 1,
    Think = 3,
    Turn = 4,
    Show = 5,
    Done = 6,
}

impl GuidePose {
    const ALL: [Self; 6] = [
        Self::Rest,
        Self::Listen,
        Self::Think,
        Self::Turn,
        Self::Show,
        Self::Done,
    ];

    fn bounds(self, id: &str) -> Option<(i32, i32, i32, i32)> {
        let (columns, rows) = match id {
            "chatgpt" => ([0, 379, 815, 1254], [0, 389, 794, 1254]),
            "claude" => ([0, 411, 848, 1254], [0, 407, 827, 1254]),
            _ => return None,
        };
        let col = self as usize % 3;
        let row = self as usize / 3;
        let x = columns[col] * 2 / 3;
        let y = rows[row] * 2 / 3;
        Some((
            x,
            y,
            columns[col + 1] * 2 / 3 - x,
            rows[row + 1] * 2 / 3 - y,
        ))
    }
}

pub(crate) struct Guide {
    pub widget: gtk4::Stack,
    frames: Vec<(GuidePose, gtk4::Image)>,
}

impl Guide {
    pub fn new(id: &'static str, size: i32) -> Self {
        let widget = gtk4::Stack::builder()
            .transition_duration(155)
            .valign(gtk4::Align::Center)
            .build();
        let mut frames = Vec::new();
        let mut targets = Vec::new();
        for pose in GuidePose::ALL {
            let Some(bounds) = pose.bounds(id) else {
                continue;
            };
            let image = crate::appearance::mascot(size);
            widget.add_child(&image);
            targets.push((bounds, image.downgrade()));
            frames.push((pose, image));
        }
        if frames.is_empty() {
            widget.add_child(&crate::appearance::mascot(size));
        } else {
            // Only load a sheet when the user actually opens that page.
            let targets = std::cell::Cell::new(Some(targets));
            widget.connect_map(move |_| {
                let Some(targets) = targets.take() else {
                    return;
                };
                glib::spawn_future_local(async move {
                    let Some(sheet) = artwork(&format!("{id}-actions")).await else {
                        return;
                    };
                    for ((x, y, w, h), image) in targets {
                        if let Some(image) = image.upgrade() {
                            let frame = sheet.new_subpixbuf(x, y, w, h);
                            image.set_paintable(Some(&gdk::Texture::for_pixbuf(&frame)));
                        }
                    }
                });
            });
        }
        Self { widget, frames }
    }

    pub fn show(&self, pose: GuidePose) {
        if let Some((_, image)) = self.frames.iter().find(|(key, _)| *key == pose) {
            self.widget
                .set_transition_type(if self.widget.settings().is_gtk_enable_animations() {
                    gtk4::StackTransitionType::Crossfade
                } else {
                    gtk4::StackTransitionType::None
                });
            self.widget.set_visible_child(image);
        }
    }
}

/// Claude's open book marks the space for future transcripts. Keep the bundled
/// cat as a fallback for a desktop app installed without the extension.
pub(crate) fn history_portrait(page: &adw::StatusPage) {
    let page = page.downgrade();
    glib::spawn_future_local(async move {
        if let Some((id, _, w, h)) = CAST.into_iter().find(|role| role.0 == "claude")
            && let Some(texture) = portrait(id, w, h).await
            && let Some(page) = page.upgrade()
        {
            page.set_paintable(Some(&texture));
        }
    });
}

pub(crate) fn picker() -> gtk4::MenuButton {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let hero = crate::appearance::mascot(124);
    pane.append(&hero);
    let caption = gtk4::Box::builder()
        .spacing(5)
        .halign(gtk4::Align::Center)
        .visible(false)
        .build();
    let name = gtk4::Label::new(None);
    name.add_css_class("koe-picker-label");
    caption.append(&name);
    caption.append(&gtk4::Image::from_icon_name("pan-down-symbolic"));
    pane.append(&caption);
    let menu = gtk4::MenuButton::builder()
        .child(&pane)
        .css_classes(["flat", "koe-picker"])
        .margin_end(10)
        .valign(gtk4::Align::Center)
        .has_frame(false)
        .can_target(false)
        .focusable(false)
        .build();
    let weak = menu.downgrade();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::Session,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            KOE_CLIPBOARD_BRIDGE_BUS_NAME,
            KOE_CLIPBOARD_BRIDGE_OBJECT_PATH,
            KOE_CLIPBOARD_BRIDGE_INTERFACE,
        )
        .await
        else {
            return;
        };
        if let Some(menu) = weak.upgrade() {
            bind_menu(&menu, proxy, hero, name, caption);
        }
    });
    menu
}

fn bind_menu(
    menu: &gtk4::MenuButton,
    proxy: gio::DBusProxy,
    hero: gtk4::Image,
    name: gtk4::Label,
    caption: gtk4::Box,
) {
    let grid = gtk4::Grid::builder()
        .column_homogeneous(true)
        .column_spacing(4)
        .row_spacing(5)
        .css_classes(["koe-tiles"])
        .build();
    let heading = gtk4::Label::new(Some("选择搭档，预览动作"));
    heading.add_css_class("heading");
    grid.attach(&heading, 0, 0, 3, 1);
    let popup = gtk4::Popover::builder().child(&grid).build();
    menu.set_popover(Some(&popup));
    let mut choices = Vec::new();
    for (i, (id, label, w, h)) in CAST.into_iter().enumerate() {
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let image = if i == 0 {
            crate::appearance::mascot(74)
        } else {
            let image = gtk4::Image::from_icon_name("avatar-default-symbolic");
            image.set_pixel_size(74);
            image
        };
        column.append(&image);
        column.append(&gtk4::Label::new(Some(label)));
        let item = gtk4::Button::builder()
            .child(&column)
            .css_classes(["flat"])
            .build();
        let host = menu.downgrade();
        let subtitle = heading.downgrade();
        let remote = proxy.clone();
        item.connect_clicked(move |_| {
            let host = host.clone();
            let subtitle = subtitle.clone();
            let response = remote.call_future(
                "SelectVoiceCompanion",
                Some(&(id,).to_variant()),
                gio::DBusCallFlags::NO_AUTO_START,
                2000,
            );
            glib::spawn_future_local(async move {
                let Some(host) = host.upgrade() else {
                    return;
                };
                let ok = response.await.ok().and_then(|v| v.get::<(bool,)>()) == Some((true,));
                if ok {
                    host.popdown();
                }
                if let Some(label) = subtitle.upgrade() {
                    label.set_label(if ok {
                        "选择搭档，预览动作"
                    } else {
                        "请在语音输入和浮窗关闭后重试"
                    });
                }
            });
        });
        if i != 0 {
            let main = hero.downgrade();
            let image = image.clone();
            let remote = proxy.clone();
            glib::spawn_future_local(async move {
                if let Some(picture) = portrait(id, w, h).await {
                    image.set_paintable(Some(&picture));
                    if selected(&remote) == Some(i)
                        && let Some(main) = main.upgrade()
                    {
                        main.set_paintable(Some(&picture));
                    }
                }
            });
        }
        grid.attach(&item, (i % 3) as i32, (1 + i / 3) as i32, 1, 1);
        choices.push((item.downgrade(), image));
    }
    let weak = menu.downgrade();
    let refresh = Rc::new(move |proxy: &gio::DBusProxy| {
        let Some(menu) = weak.upgrade() else { return };
        let picked = selected(proxy);
        let enabled = picked.is_some();
        let index = picked.unwrap_or(0);
        let picture = choices[index]
            .1
            .paintable()
            .or_else(|| choices[0].1.paintable());
        hero.set_paintable(picture.as_ref());
        hero.set_pixel_size(if enabled { 124 } else { 146 });
        name.set_text(CAST[index].1);
        caption.set_visible(enabled);
        menu.set_can_target(enabled);
        menu.set_focusable(enabled);
        menu.set_tooltip_text(enabled.then_some("切换语音搭档"));
        for (i, (item, _)) in choices.iter().enumerate() {
            if let Some(item) = item.upgrade() {
                if i == index {
                    item.add_css_class("picked");
                } else {
                    item.remove_css_class("picked");
                }
            }
        }
    });
    refresh(&proxy);
    let changed = refresh.clone();
    proxy.connect_local("g-properties-changed", false, move |args| {
        if let Ok(proxy) = args[0].get::<gio::DBusProxy>() {
            changed(&proxy);
        }
        None
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| refresh(proxy));
}

fn selected(proxy: &gio::DBusProxy) -> Option<usize> {
    proxy.name_owner()?;
    let id = proxy.cached_property("VoiceCompanion")?.get::<String>()?;
    CAST.iter().position(|role| role.0 == id)
}

#[cfg(test)]
mod action_art_tests {
    use super::*;

    #[test]
    fn panel_expressions_are_distinct_drawings_inside_the_packaged_sheets() {
        for actor in ["chatgpt", "claude"] {
            let mut seen = std::collections::HashSet::new();
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../packaging/gnome-extension/koe@silverkurali.org/companions")
                .join(format!("{actor}-actions.png"));
            // Fedora's GdkPixbuf loader needs a nested sandbox. Validate the
            // actual artwork in headless builders without relaxing isolation.
            let original = image::open(path).unwrap();
            assert_eq!((original.width(), original.height()), (1254, 1254));
            let sheet = original.resize_exact(836, 836, image::imageops::FilterType::Nearest);
            for pose in GuidePose::ALL {
                let (x, y, w, h) = pose.bounds(actor).unwrap();
                assert!(x >= 0 && y >= 0 && w > 230 && h > 230);
                assert!(x + w <= 836 && y + h <= 836);
                let frame = sheet
                    .crop_imm(x as u32, y as u32, w as u32, h as u32)
                    .into_rgba8();
                let opaque = frame.pixels().filter(|pixel| pixel[3] > 240).count();
                assert!(opaque > (w * h / 10) as usize);
                assert!(seen.insert(frame.into_raw()));
            }
        }
        assert!(GuidePose::Listen.bounds("cat").is_none());
    }
}
