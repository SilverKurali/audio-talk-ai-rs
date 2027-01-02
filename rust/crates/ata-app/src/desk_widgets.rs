//! Shared, scrollable work surfaces for vocabulary, drafts and attachments.
use gtk4::prelude::*;
use libadwaita::{self as adw, prelude::*};

pub(crate) struct Sheet {
    pub page: adw::NavigationPage,
    pub toolbar: adw::ToolbarView,
    pub header: adw::HeaderBar,
    pub body: gtk4::Box,
    pub title: gtk4::Label,
    pub detail: gtk4::Label,
    pub badge: gtk4::Label,
    pub guide: crate::companions::Guide,
}

pub(crate) fn line(text: &str, class: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .css_classes([class])
        .build()
}

impl Sheet {
    pub fn new(tag: &str, caption: &str, actor: &'static str) -> Self {
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        toolbar.add_top_bar(&header);
        let body = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(18)
            .margin_start(18)
            .margin_end(18)
            .margin_top(10)
            .margin_bottom(24)
            .build();
        let hero = gtk4::Box::builder()
            .spacing(12)
            .css_classes(["koe-hero", "koe-sheet"])
            .build();
        let copy = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(5)
            .valign(gtk4::Align::Center)
            .hexpand(true)
            .build();
        let badge = line("", "koe-state");
        badge.set_halign(gtk4::Align::Start);
        let title = line(caption, "koe-headline");
        let detail = line("", "koe-detail");
        copy.append(&badge);
        copy.append(&title);
        copy.append(&detail);
        hero.append(&copy);
        let guide = crate::companions::Guide::new(actor, 104);
        hero.append(&guide.widget);
        body.append(&hero);
        let clamp = adw::Clamp::builder().maximum_size(760).child(&body).build();
        let scroll = gtk4::ScrolledWindow::builder()
            .child(&clamp)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .build();
        toolbar.set_content(Some(&scroll));
        let page = adw::NavigationPage::builder()
            .tag(tag)
            .title(caption)
            .child(&toolbar)
            .build();
        Self {
            page,
            toolbar,
            header,
            body,
            title,
            detail,
            badge,
            guide,
        }
    }
}

pub(crate) fn icon_button(icon: &str, tooltip: &str) -> gtk4::Button {
    gtk4::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "circular"])
        .build()
}

pub(crate) fn parent(widget: &impl IsA<gtk4::Widget>) -> Option<gtk4::Window> {
    widget.root()?.downcast().ok()
}

pub(crate) async fn confirm(
    widget: &impl IsA<gtk4::Widget>,
    title: &str,
    body: &str,
    verb: &str,
) -> bool {
    let dialog = adw::MessageDialog::new(parent(widget).as_ref(), Some(title), Some(body));
    dialog.add_responses(&[("cancel", "取消"), ("accept", verb)]);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("accept", adw::ResponseAppearance::Destructive);
    dialog.choose_future().await == "accept"
}

pub(crate) fn action(icon: &str, text: &str) -> gtk4::Button {
    let content = adw::ButtonContent::builder()
        .icon_name(icon)
        .label(text)
        .build();
    gtk4::Button::builder()
        .child(&content)
        .css_classes(["koe-action"])
        .build()
}

pub(crate) fn rail() -> gtk4::Box {
    gtk4::Box::builder()
        .spacing(16)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(22)
        .margin_end(22)
        .build()
}
