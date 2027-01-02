use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::HistoryStore;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;

use crate::page_doctor::copy_text_to_clipboard;
use crate::scroll_top_fab::wrap_with_scroll_top_fab;
use crate::viewmodel::{filter_history, format_history_export_json, format_history_export_txt};

fn history_view(has_entries: bool, has_matches: bool) -> &'static str {
    if !has_entries {
        "welcome"
    } else if has_matches {
        "entries"
    } else {
        "no-results"
    }
}

pub(crate) struct HistoryPage {
    pub nav_page: adw::NavigationPage,
    summary_label: gtk4::Label,
    search_entry: gtk4::SearchEntry,
    list_box: gtk4::ListBox,
    results: gtk4::Stack,
    tools: gtk4::Box,
    delete_selected: gtk4::Button,
    selected_ids: Rc<RefCell<HashSet<u64>>>,
    history: Arc<HistoryStore>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl HistoryPage {
    pub fn new(
        history: Arc<HistoryStore>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();

        let summary_label = gtk4::Label::builder()
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();
        root.append(&summary_label);

        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();

        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text("搜索转写历史…")
            .hexpand(true)
            .build();

        let delete_selected_btn = gtk4::Button::builder()
            .label("删除选中")
            .css_classes(["destructive-action"])
            .build();

        let date_delete_btn = gtk4::MenuButton::builder().label("按日期删除").build();
        let export_txt_btn = gtk4::Button::builder().label("导出 TXT").build();
        let export_json_btn = gtk4::Button::builder().label("导出 JSON").build();

        toolbar.append(&search_entry);
        toolbar.append(&delete_selected_btn);
        toolbar.append(&date_delete_btn);
        toolbar.append(&export_txt_btn);
        toolbar.append(&export_json_btn);
        root.append(&toolbar);

        let welcome = adw::StatusPage::builder()
            .title("还没有转写记录")
            .description("完成一次语音输入后，就能在这里查找和复制文字。")
            .paintable(&crate::appearance::mascot_paintable())
            .build();
        crate::companions::history_portrait(&welcome);

        let clear = gtk4::Button::builder()
            .label("清空搜索")
            .css_classes(["pill"])
            .halign(gtk4::Align::Center)
            .build();
        let entry = search_entry.downgrade();
        clear.connect_clicked(move |_| {
            if let Some(entry) = entry.upgrade() {
                entry.set_text("");
                entry.grab_focus();
            }
        });
        let no_results = adw::StatusPage::builder()
            .title("没找到匹配的转写")
            .description("试试更短的关键词，或清空搜索查看全部记录。")
            .icon_name("system-search-symbolic")
            .child(&clear)
            .build();

        let list_box = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();

        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&list_box)
            .build();
        let scroller_overlay = wrap_with_scroll_top_fab(&scroller);
        let results = gtk4::Stack::builder().vexpand(true).build();
        results.add_named(&welcome, Some("welcome"));
        results.add_named(&no_results, Some("no-results"));
        results.add_named(&scroller_overlay, Some("entries"));
        root.append(&results);
        let tools = toolbar;

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&root));

        let nav_page = adw::NavigationPage::builder()
            .tag("history")
            .title("转写历史")
            .child(&toolbar)
            .build();

        let page = Rc::new(Self {
            nav_page,
            summary_label,
            search_entry: search_entry.clone(),
            list_box,
            results,
            tools,
            delete_selected: delete_selected_btn.clone(),
            selected_ids: Rc::new(RefCell::new(HashSet::new())),
            history: history.clone(),
            toast_overlay: toast_overlay.clone(),
            tokio_handle: tokio_handle.clone(),
        });

        // Live search filtering.
        {
            let page_ref = page.clone();
            search_entry.connect_search_changed(move |_| {
                page_ref.refresh();
            });
        }

        // Delete selected entries asynchronously.
        {
            let page_ref = page.clone();
            delete_selected_btn.connect_clicked(move |_| {
                let ids: Vec<u64> = page_ref.selected_ids.borrow().iter().copied().collect();
                if ids.is_empty() {
                    page_ref
                        .toast_overlay
                        .add_toast(adw::Toast::new("请先勾选要删除的记录"));
                    return;
                }
                let store = page_ref.history.clone();
                let (tx, rx) = async_channel::bounded(1);
                page_ref.tokio_handle.spawn_blocking(move || {
                    let count = store.delete_by_ids(&ids);
                    let _ = tx.send_blocking(count);
                });
                let page_done = page_ref.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(deleted) = rx.recv().await {
                        page_done.selected_ids.borrow_mut().clear();
                        page_done.refresh();
                        page_done
                            .toast_overlay
                            .add_toast(adw::Toast::new(&format!("已删除 {deleted} 条记录")));
                    }
                });
            });
        }

        // Date-range delete popover.
        {
            let popover_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(8)
                .margin_top(12)
                .margin_bottom(12)
                .margin_start(12)
                .margin_end(12)
                .build();

            let initial_today = Utc::now().format("%Y-%m-%d").to_string();
            let last_default_date = Rc::new(RefCell::new(initial_today.clone()));
            let from_entry = gtk4::Entry::builder()
                .placeholder_text("开始日期 YYYY-MM-DD")
                .text(&initial_today)
                .build();
            let to_entry = gtk4::Entry::builder()
                .placeholder_text("结束日期 YYYY-MM-DD")
                .text(&initial_today)
                .build();
            let confirm_btn = gtk4::Button::builder()
                .label("确认按日期删除")
                .css_classes(["destructive-action"])
                .build();

            popover_box.append(&gtk4::Label::builder().label("开始日期 (UTC)").xalign(0.0).build());
            popover_box.append(&from_entry);
            popover_box.append(&gtk4::Label::builder().label("结束日期 (UTC)").xalign(0.0).build());
            popover_box.append(&to_entry);
            popover_box.append(&confirm_btn);

            let popover = gtk4::Popover::builder().child(&popover_box).build();
            {
                let from_ref = from_entry.clone();
                let to_ref = to_entry.clone();
                let last_def = last_default_date.clone();
                popover.connect_show(move |_| {
                    let now_today = Utc::now().format("%Y-%m-%d").to_string();
                    let prev_def = last_def.borrow().clone();
                    if from_ref.text().trim().is_empty() || from_ref.text().as_str() == prev_def {
                        from_ref.set_text(&now_today);
                    }
                    if to_ref.text().trim().is_empty() || to_ref.text().as_str() == prev_def {
                        to_ref.set_text(&now_today);
                    }
                    *last_def.borrow_mut() = now_today;
                });
            }
            date_delete_btn.set_popover(Some(&popover));

            let page_ref = page.clone();
            let pop_ref = popover.clone();
            confirm_btn.connect_clicked(move |_| {
                let from_text = from_entry.text();
                let to_text = to_entry.text();
                let Some((from_dt, to_dt)) = parse_utc_date_range(&from_text, &to_text) else {
                    page_ref
                        .toast_overlay
                        .add_toast(adw::Toast::new("日期格式无效，请使用 YYYY-MM-DD 且开始日期不晚于结束日期"));
                    return;
                };
                pop_ref.popdown();
                let store = page_ref.history.clone();
                let (tx, rx) = async_channel::bounded(1);
                page_ref.tokio_handle.spawn_blocking(move || {
                    let count = store.delete_by_date_range(from_dt, to_dt);
                    let _ = tx.send_blocking(count);
                });
                let page_done = page_ref.clone();
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(deleted) = rx.recv().await {
                        page_done.selected_ids.borrow_mut().clear();
                        page_done.refresh();
                        page_done
                            .toast_overlay
                            .add_toast(adw::Toast::new(&format!("已按日期删除 {deleted} 条记录")));
                    }
                });
            });
        }

        // Export TXT.
        {
            let page_ref = page.clone();
            let win_ref = parent_window.clone();
            export_txt_btn.connect_clicked(move |_| {
                trigger_export(&page_ref, &win_ref, ExportFormat::Txt);
            });
        }

        // Export JSON.
        {
            let page_ref = page.clone();
            let win_ref = parent_window;
            export_json_btn.connect_clicked(move |_| {
                trigger_export(&page_ref, &win_ref, ExportFormat::Json);
            });
        }

        page.refresh();
        page
    }

    pub fn refresh(&self) {
        let (count, chars, duration) = self.history.stats();
        self.summary_label.set_text(&format!(
            "共 {count} 条记录  ·  累计 {chars} 字  ·  音频时长 {duration:.1} 秒"
        ));

        let query = self.search_entry.text();
        let all_entries = self.history.export_all();
        let visible = filter_history(&all_entries, &query);

        self.list_box.remove_all();
        self.results
            .set_visible_child_name(history_view(!all_entries.is_empty(), !visible.is_empty()));
        self.summary_label.set_visible(!all_entries.is_empty());
        self.tools.set_visible(!all_entries.is_empty());
        // A hidden result must never be part of a bulk delete.
        let visible_ids: HashSet<_> = visible.iter().map(|entry| entry.id).collect();
        self.selected_ids
            .borrow_mut()
            .retain(|id| visible_ids.contains(id));
        self.delete_selected
            .set_sensitive(!self.selected_ids.borrow().is_empty());

        for entry in visible {
            let row_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .margin_top(10)
                .margin_bottom(10)
                .margin_start(12)
                .margin_end(12)
                .build();

            let is_checked = self.selected_ids.borrow().contains(&entry.id);
            let check = gtk4::CheckButton::builder()
                .active(is_checked)
                .valign(gtk4::Align::Start)
                .build();
            {
                let selected_ref = self.selected_ids.clone();
                let delete = self.delete_selected.clone();
                let id = entry.id;
                check.connect_toggled(move |btn| {
                    let mut set = selected_ref.borrow_mut();
                    if btn.is_active() {
                        set.insert(id);
                    } else {
                        set.remove(&id);
                    }
                    delete.set_sensitive(!set.is_empty());
                });
            }

            let content_col = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(4)
                .hexpand(true)
                .build();

            let ts = entry.created_at.to_rfc3339_opts(SecondsFormat::Secs, true);
            let meta = gtk4::Label::builder()
                .label(format!(
                    "{ts}  ·  {:.1}s  ·  {} 字",
                    entry.duration_sec, entry.chars
                ))
                .xalign(0.0)
                .css_classes(["caption", "dim-label"])
                .build();

            let text_lbl = gtk4::Label::builder()
                .label(&entry.text)
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .build();

            content_col.append(&meta);
            content_col.append(&text_lbl);

            let copy_btn = gtk4::Button::builder()
                .label("复制")
                .valign(gtk4::Align::Center)
                .css_classes(["flat"])
                .build();
            {
                let text = entry.text.clone();
                let toasts = self.toast_overlay.clone();
                let handle = self.tokio_handle.clone();
                copy_btn.connect_clicked(move |_| {
                    copy_text_to_clipboard(&text, &handle);
                    toasts.add_toast(adw::Toast::new("已复制到剪贴板"));
                });
            }

            row_box.append(&check);
            row_box.append(&content_col);
            row_box.append(&copy_btn);

            let list_row = gtk4::ListBoxRow::builder()
                .activatable(false)
                .selectable(false)
                .child(&row_box)
                .build();
            self.list_box.append(&list_row);
        }
    }
}

#[derive(Clone, Copy)]
enum ExportFormat {
    Txt,
    Json,
}

fn trigger_export(page: &Rc<HistoryPage>, parent: &adw::ApplicationWindow, format: ExportFormat) {
    let (title, default_name) = match format {
        ExportFormat::Txt => ("导出转写历史 (.txt)", "koe-history.txt"),
        ExportFormat::Json => ("导出转写历史 (.json)", "koe-history.json"),
    };
    let dialog = gtk4::FileDialog::builder()
        .title(title)
        .initial_name(default_name)
        .build();

    let store = page.history.clone();
    let query = page.search_entry.text().to_string();
    let toasts = page.toast_overlay.clone();
    let handle = page.tokio_handle.clone();

    dialog.save(Some(parent), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(path) = file.path() else {
            toasts.add_toast(adw::Toast::new("仅支持导出到本地文件系统路径"));
            return;
        };
        let entries = filter_history(&store.export_all(), &query);
        let payload = match format {
            ExportFormat::Txt => format_history_export_txt(&entries),
            ExportFormat::Json => format_history_export_json(&entries),
        };
        let (tx, rx) = async_channel::bounded(1);
        let dest = path.clone();
        handle.spawn_blocking(move || {
            let res = std::fs::write(&dest, payload).map_err(|e| e.to_string());
            let _ = tx.send_blocking(res);
        });
        let toasts_done = toasts.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(write_res) = rx.recv().await {
                match write_res {
                    Ok(()) => {
                        toasts_done.add_toast(adw::Toast::new(&format!(
                            "已导出到 {}",
                            path.display()
                        )));
                    }
                    Err(err) => {
                        toasts_done.add_toast(adw::Toast::new(&format!("导出失败：{err}")));
                    }
                }
            }
        });
    });
}

fn parse_utc_date_range(from_str: &str, to_str: &str) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let from_date = NaiveDate::parse_from_str(from_str.trim(), "%Y-%m-%d").ok()?;
    let to_date = NaiveDate::parse_from_str(to_str.trim(), "%Y-%m-%d").ok()?;
    if from_date > to_date {
        return None;
    }
    let from_dt = DateTime::<Utc>::from_naive_utc_and_offset(from_date.and_hms_opt(0, 0, 0)?, Utc);
    let to_dt = DateTime::<Utc>::from_naive_utc_and_offset(
        to_date.and_hms_nano_opt(23, 59, 59, 999_999_999)?,
        Utc,
    );
    Some((from_dt, to_dt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_distinguishes_onboarding_from_no_search_results() {
        assert_eq!(history_view(false, false), "welcome");
        assert_eq!(history_view(true, false), "no-results");
        assert_eq!(history_view(true, true), "entries");
    }

    #[test]
    fn parse_utc_date_range_validates_format_and_order() {
        let (from, to) = parse_utc_date_range("2026-12-01", "2026-12-28").unwrap();
        assert_eq!(from.to_rfc3339(), "2026-12-01T00:00:00+00:00");
        assert_eq!(to.to_rfc3339(), "2026-12-28T23:59:59.999999999+00:00");

        assert!(parse_utc_date_range("2026-12-29", "2026-12-28").is_none());
        assert!(parse_utc_date_range("not-a-date", "2026-12-28").is_none());
        assert!(parse_utc_date_range("2026-12-01", "2026-02-30").is_none());
    }
}
