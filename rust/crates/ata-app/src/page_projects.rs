use std::{rc::Rc, sync::Arc};

use ata_core::{
    AppState, VoiceConfig,
    project::{self, Word},
};
use gtk4::{glib, prelude::*};
use libadwaita::{self as adw, prelude::*};

use crate::companions::GuidePose;
use crate::desk_widgets::{self as desk, Sheet};

pub(crate) struct Projects {
    pub page: adw::NavigationPage,
    pub apply: gtk4::Button,
    sheet: Sheet,
    enabled: adw::SwitchRow,
    pin: adw::EntryRow,
    add: gtk4::Button,
    query: gtk4::SearchEntry,
    list: gtk4::ListBox,
    empty: gtk4::Label,
    state: Arc<AppState>,
    toast: adw::ToastOverlay,
    runtime: tokio::runtime::Handle,
}

fn scope_name(project: &str) -> &str {
    if project.is_empty() {
        "通用"
    } else {
        project
    }
}

impl Projects {
    pub fn new(
        state: Arc<AppState>,
        toast: adw::ToastOverlay,
        runtime: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let sheet = Sheet::new("accuracy-projects", "项目词库", "claude");
        let apply = gtk4::Button::builder()
            .label("保存范围")
            .css_classes(["koe-next"])
            .build();
        sheet.header.pack_end(&apply);
        let group = adw::PreferencesGroup::new();
        let enabled = adw::SwitchRow::builder()
            .title("按项目区分词库")
            .subtitle("在支持的编辑器里自动切换。识别不出项目时用通用词库。")
            .build();
        let pin = adw::EntryRow::builder()
            .title("固定项目名 · 留空自动识别")
            .build();
        group.add(&enabled);
        group.add(&pin);
        sheet.body.append(&group);
        let words = adw::PreferencesGroup::builder().title("个人词条").build();
        let add = gtk4::Button::builder()
            .label("补一个词")
            .css_classes(["flat", "koe-warm"])
            .build();
        words.set_header_suffix(Some(&add));
        let query = gtk4::SearchEntry::builder()
            .placeholder_text("搜索项目、听错的词或正确写法")
            .build();
        let list = gtk4::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk4::SelectionMode::None)
            .margin_top(8)
            .build();
        let empty = desk::line("", "dim-label");
        empty.set_margin_top(8);
        words.add(&query);
        words.add(&list);
        words.add(&empty);
        sheet.body.append(&words);
        let footer = desk::line(
            "词条只在这台电脑使用。删除后如有需要可重新学习。",
            "caption",
        );
        footer.set_halign(gtk4::Align::Center);
        footer.set_margin_start(12);
        footer.set_margin_end(12);
        footer.set_margin_top(8);
        footer.set_margin_bottom(8);
        sheet.toolbar.add_bottom_bar(&footer);
        let mut updates = state.words_changed();
        let view = Rc::new(Self {
            page: sheet.page.clone(),
            sheet,
            apply,
            enabled,
            pin,
            add,
            query,
            list,
            empty,
            state,
            toast,
            runtime,
        });
        let weak = Rc::downgrade(&view);
        view.page.connect_showing(move |_| {
            if let Some(view) = weak.upgrade() {
                view.sync(&view.state.current_config().voice);
            }
        });
        let weak = Rc::downgrade(&view);
        view.query.connect_search_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.refresh();
            }
        });
        let weak = Rc::downgrade(&view);
        view.enabled.connect_active_notify(move |_| {
            if let Some(view) = weak.upgrade() {
                view.changed();
            }
        });
        let weak = Rc::downgrade(&view);
        view.pin.connect_changed(move |_| {
            if let Some(view) = weak.upgrade() {
                view.changed();
            }
        });
        let weak = Rc::downgrade(&view);
        view.add.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.edit(None);
            }
        });
        let weak = Rc::downgrade(&view);
        glib::spawn_future_local(async move {
            while updates.changed().await.is_ok() {
                let Some(view) = weak.upgrade() else {
                    break;
                };
                if view.page.is_mapped() {
                    view.refresh();
                }
            }
        });
        view
    }

    pub fn settings(&self) -> (bool, String) {
        (self.enabled.is_active(), self.pin.text().trim().to_owned())
    }

    pub fn sync(self: &Rc<Self>, cfg: &VoiceConfig) {
        self.enabled.set_active(cfg.project_memory);
        self.pin.set_text(&cfg.pinned_project);
        self.enabled.set_sensitive(cfg.resay);
        self.add.set_sensitive(cfg.enabled && cfg.resay);
        self.changed();
        self.refresh();
    }

    fn changed(&self) {
        let cfg = self.state.current_config().voice;
        self.pin
            .set_sensitive(cfg.resay && self.enabled.is_active());
        self.apply.set_sensitive(
            cfg.resay && self.settings() != (cfg.project_memory, cfg.pinned_project),
        );
    }

    fn selected(&self) -> String {
        let cfg = self.state.current_config().voice;
        if !cfg.project_memory {
            String::new()
        } else if !cfg.pinned_project.is_empty() {
            cfg.pinned_project
        } else {
            self.state.project_scope().name
        }
    }

    fn refresh(self: &Rc<Self>) {
        let cfg = self.state.current_config().voice;
        let mode = if !cfg.resay || !cfg.enabled {
            "已暂停"
        } else if !cfg.remember_resay {
            "本次会话"
        } else {
            "仅本机"
        };
        let project = self.selected();
        let origin = if !cfg.project_memory {
            "所有窗口"
        } else if !cfg.pinned_project.is_empty() {
            "已固定"
        } else {
            "上次录音"
        };
        self.sheet
            .title
            .set_text(&format!("{} · {}", origin, scope_name(&project)));
        let entries = self.state.word_list();
        let pending = entries.iter().filter(|w| w.count == 1).count();
        self.sheet.badge.set_text(&format!(
            "{mode}  ·  {} 个词  ·  {pending} 个候选",
            entries.len()
        ));
        self.sheet.detail.set_text(if cfg.resay && cfg.enabled {
            "试说「调用星河，不对，是 StarBridge」。同一用法成功纠正两次，下次直接说「调用星河」就行。"
        } else { "在「识别与词库」启用重说纠错，并打开语音输入，就能继续学习。" });
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        let query = self.query.text().trim().to_lowercase();
        self.sheet.guide.show(if !cfg.resay || !cfg.enabled {
            GuidePose::Rest
        } else if !query.is_empty() {
            GuidePose::Turn
        } else if pending > 0 {
            GuidePose::Think
        } else if !entries.is_empty() {
            GuidePose::Done
        } else {
            GuidePose::Show
        });
        for item in entries {
            let place = scope_name(&item.project);
            if ![place, &item.verb, &item.alias, &item.term]
                .iter()
                .any(|s| s.to_lowercase().contains(&query))
            {
                continue;
            }
            let phase = if item.verb.is_empty() {
                "手动添加"
            } else if item.count == 1 {
                "再纠正一次"
            } else {
                "已学会"
            };
            let usage = if item.verb.is_empty() {
                String::new()
            } else {
                format!("用在「{}」后  ·  ", item.verb)
            };
            let row = adw::ActionRow::builder()
                .title(format!("{}  →  {}", item.alias, item.term))
                .subtitle(format!("{place}  ·  {usage}{phase}"))
                .use_markup(false)
                .build();
            let edit = desk::icon_button("document-edit-symbolic", "校准为固定词");
            let remove = desk::icon_button("user-trash-symbolic", "忘记这个词");
            row.add_suffix(&edit);
            row.add_suffix(&remove);
            edit.set_sensitive(cfg.resay && cfg.enabled);
            let weak = Rc::downgrade(self);
            let word = item.clone();
            edit.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.edit(Some(&word));
                }
            });
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    let word = item.clone();
                    view.update("已忘记这个词", move |state| state.remove_word(&word));
                }
            });
            self.list.append(&row);
        }
        let empty = self.list.first_child().is_none();
        self.list.set_visible(!empty);
        self.empty.set_visible(empty);
        self.empty.set_text(if query.is_empty() {
            "纠正过的新词会出现在这里，也可以直接补一个词。"
        } else {
            "没有找到匹配的词。"
        });
    }

    fn edit(self: &Rc<Self>, old: Option<&Word>) {
        let dialog = adw::MessageDialog::new(
            desk::parent(&self.page).as_ref(),
            Some(if old.is_some() {
                "校准这个词"
            } else {
                "补一个词"
            }),
            Some("同一词库里的相同听法将统一使用这个写法。每个词 2 到 32 字，请勿输入密钥或密码。"),
        );
        let fields = adw::PreferencesGroup::new();
        let project = adw::EntryRow::builder().title("项目 · 留空为通用").build();
        let alias = adw::EntryRow::builder().title("经常听成").build();
        let term = adw::EntryRow::builder()
            .title("正确写法")
            .activates_default(true)
            .build();
        project.set_text(&self.selected());
        if let Some(word) = old {
            project.set_text(&word.project);
            alias.set_text(&word.alias);
            term.set_text(&word.term);
            project.set_editable(false);
            alias.set_editable(false);
        }
        fields.add(&project);
        fields.add(&alias);
        fields.add(&term);
        dialog.set_extra_child(Some(&fields));
        dialog.add_responses(&[("cancel", "取消"), ("save", "保存")]);
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("save"));
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("save", old.is_some());
        for field in [&project, &alias, &term] {
            let d = dialog.downgrade();
            let (p, a, t) = (project.downgrade(), alias.downgrade(), term.downgrade());
            field.connect_changed(move |_| {
                if let (Some(d), Some(p), Some(a), Some(t)) =
                    (d.upgrade(), p.upgrade(), a.upgrade(), t.upgrade())
                {
                    d.set_response_enabled(
                        "save",
                        project::valid_project(p.text().trim())
                            && project::valid_pair(a.text().trim(), t.text().trim()),
                    );
                }
            });
        }
        gtk4::prelude::GtkWindowExt::set_focus(
            &dialog,
            Some(if old.is_some() { &term } else { &alias }),
        );
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("save"), move |_, _| {
            if let Some(view) = weak.upgrade() {
                let (p, a, t) = (project.text(), alias.text(), term.text());
                view.query.set_text("");
                view.update("已保存词条", move |state| state.set_word(&p, &a, &t));
            }
        });
        dialog.present();
    }

    fn update(
        &self,
        success: &'static str,
        action: impl FnOnce(&AppState) -> Result<(), String> + Send + 'static,
    ) {
        let state = self.state.clone();
        let result = self.runtime.spawn_blocking(move || action(&state));
        let toast = self.toast.clone();
        glib::spawn_future_local(async move {
            let message = match result.await {
                Ok(Ok(())) => success.into(),
                Ok(Err(text)) => text,
                Err(_) => "未能更新词库".into(),
            };
            toast.add_toast(adw::Toast::new(&message));
        });
    }
}
