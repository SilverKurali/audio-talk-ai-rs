use crate::companions::GuidePose;
use crate::desk_widgets::{self as desk, Sheet};
use ata_core::{
    AppState, VoiceState, VoiceStatus,
    forms::{Effect, FIELDS, LIMIT, Report, TOO_LONG, Target},
};
use gtk4::{gdk, glib, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

const PROMPTS: [(&str, &str); 3] = [
    ("发生了什么？", "例如，点保存后窗口卡住了，过几秒就退出。"),
    (
        "怎样才能再次遇到？",
        "按操作顺序说。例如，打开设置，改一个热词，再点保存。",
    ),
    (
        "你希望看到什么？",
        "例如，保存成功后回到设置页，新热词立即生效。",
    ),
];

#[derive(Clone, Copy, Default, PartialEq)]
enum Edit {
    #[default]
    Idle,
    Started,
    Changed,
    TooLong,
}

fn connect_answer_edits(buf: &gtk4::TextBuffer, edit: impl Fn(&gtk4::TextBuffer, Edit) + 'static) {
    // GTK emits separate changes for deleting a selection and pasting over
    // it. Keep the original answer until the whole replacement is validated.
    let pending = Rc::new(Cell::new(Edit::Idle));
    let started = pending.clone();
    buf.connect_begin_user_action(move |_| started.set(Edit::Started));
    let ended = pending.clone();
    let edit = Rc::new(edit);
    let finish = edit.clone();
    buf.connect_end_user_action(move |buf| {
        let action = ended.take();
        if matches!(action, Edit::Changed | Edit::TooLong) {
            finish(buf, action);
        }
    });
    let notify = Rc::new(move |buf: &gtk4::TextBuffer, action| match pending.get() {
        Edit::Idle => edit(buf, action),
        Edit::TooLong => (),
        _ => pending.set(action),
    });
    let changed = notify.clone();
    buf.connect_changed(move |buf| changed(buf, Edit::Changed));
    // Reject the insertion before it can enter GTK's undo history.
    buf.connect_insert_text(move |buf, _, text| {
        if text
            .chars()
            .nth(LIMIT.saturating_sub(buf.char_count() as usize))
            .is_some()
        {
            buf.stop_signal_emission_by_name("insert-text");
            notify(buf, Edit::TooLong);
        }
    });
}

fn save_answer(
    buf: &gtk4::TextBuffer,
    report: &mut Report,
    edit: Edit,
) -> Result<(), &'static str> {
    let text = buf.text(&buf.start_iter(), &buf.end_iter(), true);
    let result = if edit == Edit::TooLong {
        Err(TOO_LONG)
    } else {
        report.edit(&text)
    };
    if result.is_err() && text != report.current() {
        // set_text starts an irreversible action, which GTK disallows inside
        // end-user-action. Roll back in the same undo group as the paste.
        buf.delete(&mut buf.start_iter(), &mut buf.end_iter());
        buf.insert_at_cursor(report.current());
    }
    result
}

pub(crate) struct ReportPage {
    pub sheet: Sheet,
    report: RefCell<Report>,
    ticket: Cell<Option<Target>>,
    state: Arc<AppState>,
    toast: adw::ToastOverlay,
    open: Cell<bool>,
    editing: Cell<bool>,
    healthy: Cell<bool>,
    fields: Vec<gtk4::ToggleButton>,
    editor: gtk4::TextView,
    entry: gtk4::Overlay,
    note: gtk4::Label,
    summary: gtk4::ListBox,
    rows: Vec<adw::ActionRow>,
    status: gtk4::Label,
    partial: gtk4::Label,
    hint: gtk4::Label,
    steps: gtk4::Box,
    review: gtk4::Box,
    back: gtk4::Button,
    next: gtk4::Button,
    copy: gtk4::Button,
    collect: gtk4::Button,
    leave: Rc<dyn Fn()>,
}

impl ReportPage {
    pub fn new(
        state: Arc<AppState>,
        toast: adw::ToastOverlay,
        healthy: bool,
        leave: Rc<dyn Fn()>,
        send: Rc<dyn Fn(String)>,
    ) -> Rc<Self> {
        let sheet = Sheet::new("voice-report", "语音填表", "chatgpt");
        let cancel = gtk4::Button::builder()
            .label("取消填表")
            .css_classes(["flat"])
            .build();
        sheet.header.pack_end(&cancel);
        let tabs = gtk4::Box::builder()
            .homogeneous(true)
            .css_classes(["linked", "koe-fields"])
            .build();
        let mut fields = Vec::new();
        for (i, name) in FIELDS.into_iter().chain(["预览"]).enumerate() {
            let label = if i < FIELDS.len() {
                format!("{}  {name}", i + 1)
            } else {
                name.to_string()
            };
            let button = gtk4::ToggleButton::with_label(&label);
            button.set_group(fields.first());
            tabs.append(&button);
            fields.push(button);
        }
        sheet.body.append(&tabs);
        let area = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let status = desk::line("", "koe-warm");
        let editor = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .pixels_above_lines(2)
            .pixels_below_lines(2)
            .accepts_tab(false)
            .css_classes(["koe-edit"])
            .build();
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(122)
            .max_content_height(285)
            .propagate_natural_height(true)
            .child(&editor)
            .build();
        let partial = desk::line("", "koe-live-text");
        partial.set_visible(false);
        partial.set_lines(3);
        partial.set_yalign(0.0);
        partial.set_can_target(false);
        partial.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
        let entry = gtk4::Overlay::builder().child(&scroll).build();
        entry.add_overlay(&partial);
        let hint = desk::line("", "koe-detail");
        area.append(&status);
        area.append(&entry);
        let summary = gtk4::ListBox::builder()
            .css_classes(["boxed-list", "koe-summary"])
            .selection_mode(gtk4::SelectionMode::None)
            .build();
        let rows = FIELDS
            .into_iter()
            .map(|title| {
                let row = adw::ActionRow::builder()
                    .title(title)
                    .subtitle_lines(4)
                    .use_markup(false)
                    .activatable(true)
                    .tooltip_text("点击修改这一项")
                    .build();
                row.add_suffix(&gtk4::Image::from_icon_name("document-edit-symbolic"));
                summary.append(&row);
                row
            })
            .collect();
        area.append(&summary);
        area.append(&hint);
        sheet.body.append(&area);

        let steps = desk::rail();
        let back = gtk4::Button::with_label("上一项");
        let next = gtk4::Button::builder()
            .label("下一项")
            .css_classes(["koe-next"])
            .build();
        next.set_tooltip_text(Some("Ctrl + Enter 确认这一项"));
        steps.append(&back);
        let note = desk::line("切换窗口会暂停填表", "dim-label");
        note.set_xalign(0.5);
        steps.append(&note);
        steps.append(&next);
        let review = desk::rail();
        let collect = desk::action("folder-symbolic", "放进背包");
        let copy = gtk4::Button::builder()
            .label("复制报告")
            .css_classes(["koe-next"])
            .build();
        review.append(&collect);
        review.append(&desk::line("", "caption"));
        review.append(&copy);
        sheet.toolbar.add_bottom_bar(&steps);
        sheet.toolbar.add_bottom_bar(&review);
        let page = Rc::new(Self {
            sheet,
            state,
            toast,
            report: RefCell::default(),
            ticket: Cell::default(),
            open: Cell::default(),
            editing: Cell::default(),
            healthy: Cell::new(healthy),
            fields,
            editor,
            entry,
            note,
            summary,
            rows,
            status,
            partial,
            hint,
            steps,
            review,
            back,
            next,
            collect,
            copy,
            leave,
        });
        for (i, row) in page.rows.iter().enumerate() {
            let weak = Rc::downgrade(&page);
            row.connect_activated(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.go(i);
                    p.editor.grab_focus();
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.sheet.page.connect_map(move |_| {
            if let Some(p) = weak.upgrade() {
                p.open.set(true);
                p.activate();
            }
        });
        let weak = Rc::downgrade(&page);
        page.sheet.page.connect_unmap(move |_| {
            if let Some(p) = weak.upgrade() {
                p.open.set(false);
                p.pause();
            }
        });
        let weak = Rc::downgrade(&page);
        page.sheet.page.connect_hiding(move |_| {
            if let Some(p) = weak.upgrade() {
                p.open.set(false);
                p.pause();
            }
        });
        let weak = Rc::downgrade(&page);
        connect_answer_edits(&page.editor.buffer(), move |buf, edit| {
            let Some(p) = weak.upgrade() else {
                return;
            };
            if p.editing.replace(true) {
                return;
            }
            let edited = save_answer(buf, &mut p.report.borrow_mut(), edit);
            p.editing.set(false);
            if let Err(reason) = edited {
                p.toast.add_toast(adw::Toast::new(reason));
            }
            // A hand edit after the microphone opened takes priority over a
            // delayed final result. Keep this answer as the user's last edit.
            if p.ticket.get().is_some() {
                p.ticket.set(Some(p.state.desk.capture()));
                p.partial.set_visible(false);
            }
            p.button_label();
        });
        for (index, button) in page.fields.iter().enumerate() {
            let weak = Rc::downgrade(&page);
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.go(index);
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.back.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                let previous = p.report.borrow().step().saturating_sub(1);
                p.go(previous);
            }
        });
        let weak = Rc::downgrade(&page);
        page.next.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.advance();
            }
        });
        let keys = gtk4::EventControllerKey::new();
        let weak = Rc::downgrade(&page);
        keys.connect_key_pressed(move |_, key, _, mods| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && mods.contains(gdk::ModifierType::CONTROL_MASK)
                && let Some(p) = weak.upgrade()
                && !p.report.borrow().reviewing()
            {
                p.advance();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        page.editor.add_controller(keys);
        let weak = Rc::downgrade(&page);
        cancel.connect_clicked(move |_| {
            let Some(p) = weak.upgrade() else {
                return;
            };
            let empty = p.report.borrow().markdown().is_none();
            p.open.set(false);
            p.pause();
            glib::spawn_future_local(async move {
                if empty
                    || desk::confirm(
                        &p.sheet.page,
                        "取消填表？",
                        "会丢弃这份未保存的草稿，已经放进背包的报告会保留。",
                        "丢弃草稿",
                    )
                    .await
                {
                    p.cancel();
                } else if p.sheet.page.is_mapped() {
                    p.open.set(true);
                    p.activate();
                }
            });
        });
        let weak = Rc::downgrade(&page);
        page.copy.connect_clicked(move |button| {
            if let Some(p) = weak.upgrade()
                && let Some(report) = p.report.borrow().markdown()
            {
                button.clipboard().set_text(&report);
                p.sheet.guide.show(GuidePose::Done);
                p.toast.add_toast(adw::Toast::new("已复制 Markdown 报告"));
            }
        });
        let weak = Rc::downgrade(&page);
        page.collect.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                let report = p.report.borrow().markdown();
                if let Some(md) = report {
                    p.pause();
                    send(md);
                }
            }
        });
        page
    }

    fn advance(&self) {
        let step = self.report.borrow().step();
        self.go(step + 1);
    }

    fn go(&self, i: usize) {
        self.report.borrow_mut().go_to(i);
        self.activate();
    }

    // Only the foreground field can consume the global dictation hotkey.
    // A fresh ticket on return also invalidates pending answers from before
    // the focus switch. Do not rebuild the editor or move its caret here.
    pub fn focus_changed(&self, active: bool) {
        if !self.open.get() {
            return;
        }
        if active {
            if self.ticket.get().is_none() {
                self.ticket.set(Some(self.state.desk.capture()));
            }
        } else {
            self.pause();
        }
        self.status(&self.state.status_rx().borrow());
    }

    fn pause(&self) {
        if let Some(ticket) = self.ticket.take() {
            self.state.desk.pause(ticket);
        }
        self.partial.set_visible(false);
        self.partial.set_text("");
    }

    fn cancel(&self) {
        self.pause();
        self.report.replace(Report::default());
        for row in &self.rows {
            row.set_subtitle("");
        }
        self.write_editor("");
        (self.leave)();
    }

    fn write_editor(&self, text: &str) {
        self.editing.set(true);
        let buf = self.editor.buffer();
        buf.set_text(text);
        buf.place_cursor(&buf.start_iter());
        self.editing.set(false);
    }

    fn button_label(&self) {
        let report = self.report.borrow();
        self.next.set_label(if report.current().trim().is_empty() {
            "跳过"
        } else if report.step() + 1 == FIELDS.len() {
            "预览报告"
        } else {
            "下一项"
        });
    }

    fn activate(&self) {
        self.pause();
        let report = self.report.borrow();
        let review = report.reviewing();
        let i = report.step();
        self.fields[i].set_active(true);
        self.entry.set_visible(!review);
        self.summary.set_visible(review);
        for (row, answer) in self.rows.iter().zip(report.preview()) {
            row.set_subtitle(answer);
        }
        self.steps.set_visible(!review);
        self.review.set_visible(review);
        self.back.set_sensitive(i > 0);
        let (title, example) = if review {
            let content = report.markdown();
            self.copy.set_sensitive(content.is_some());
            self.collect.set_sensitive(content.is_some());
            self.write_editor("");
            self.sheet.badge.set_text("问题报告  ·  Markdown");
            (
                "核对一下报告",
                "点任意一项可以修改。复制或放进背包时会保留完整内容。",
            )
        } else {
            self.sheet
                .badge
                .set_text(&format!("问题报告  ·  第 {} / 3 项", i + 1));
            self.write_editor(report.current());
            PROMPTS[i]
        };
        drop(report);
        self.button_label();
        self.sheet.title.set_text(title);
        self.sheet.detail.set_text(example);
        self.focus_changed(desk::parent(&self.sheet.page).is_some_and(|w| w.is_active()));
    }

    pub fn doctor(&self, healthy: bool) {
        self.healthy.set(healthy);
        if self.ticket.get().is_some() {
            self.status(&self.state.status_rx().borrow());
        }
    }

    pub fn status(&self, status: &VoiceStatus) {
        if !self.open.get() {
            return;
        }
        let cfg = self.state.current_config();
        self.note.set_opacity(
            if cfg.app.capsule_enabled && (status.recording || status.state != VoiceState::Idle) {
                0.0
            } else {
                1.0
            },
        );
        let review = self.report.borrow().reviewing();
        let key = match cfg.voice.push_to_talk.trim() {
            "" => "F9",
            s => s,
        };
        let text = if self.ticket.get().is_none() {
            "填表已暂停 · 回到这个窗口继续".into()
        } else if review {
            "预览中 · 切换窗口可恢复普通听写".into()
        } else if !self.healthy.get() || !cfg.voice.enabled {
            "语音暂不可用 · 可以直接打字".into()
        } else {
            match status.state {
                VoiceState::Recording => format!(
                    "正在听 · {}停止",
                    if cfg.voice.mode == "hold" {
                        format!("松开 {key} ")
                    } else {
                        format!("再按 {key} ")
                    }
                ),
                VoiceState::Connecting | VoiceState::StoppingDelayed | VoiceState::Stopping => {
                    "正在处理这一项…".into()
                }
                VoiceState::Error => "没有听清，可以重说或打字".into(),
                VoiceState::Idle => {
                    if cfg.voice.mode == "hold" {
                        format!("按住 {key} 回答，或直接打字")
                    } else {
                        format!("按 {key} 回答，或直接打字")
                    }
                }
            }
        };
        let pose = if self.ticket.get().is_none() {
            GuidePose::Rest
        } else if review {
            GuidePose::Show
        } else {
            match status.state {
                VoiceState::Recording => GuidePose::Listen,
                VoiceState::Connecting | VoiceState::Stopping | VoiceState::StoppingDelayed => {
                    GuidePose::Think
                }
                _ if self.report.borrow().step() > 0 => GuidePose::Show,
                _ => GuidePose::Think,
            }
        };
        self.sheet.guide.show(pose);
        self.status.set_text(&text);
        if !status.recording {
            self.partial.set_visible(false);
        }
        self.hint.set_text(if review {
            "草稿只保留到退出。想下次继续用，可以把报告放进背包。"
        } else {
            "每次录音填写当前项并自动前进。也可以单独说「上一项」「跳过」或「取消填表」。"
        });
    }

    pub fn partial(&self, text: &str) {
        if self.report.borrow().reviewing()
            || !self
                .ticket
                .get()
                .is_some_and(|t| self.state.desk.receives_preview(t))
            || !self.state.status_rx().borrow().recording
        {
            return;
        }
        let offset = text
            .char_indices()
            .rev()
            .nth(179)
            .map(|(pos, _)| pos)
            .unwrap_or(0);
        self.partial.set_text(&text[offset..]);
        self.partial.set_visible(!text.trim().is_empty());
    }

    pub fn answer(&self, target: Target, text: &str, literal: bool) {
        if self.ticket.get() != Some(target) {
            return;
        }
        let effect = self.report.borrow_mut().answer(text, literal);
        match effect {
            Ok(Effect::Cancel) => self.cancel(),
            Ok(Effect::Changed) => self.activate(),
            Err(message) => self.toast.add_toast(adw::Toast::new(message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_replacement_does_not_commit_the_intermediate_deletion() {
        let buf = gtk4::TextBuffer::default();
        buf.set_enable_undo(true);
        let report = Rc::new(RefCell::new(Report::default()));
        let draft = report.clone();
        let restoring = Cell::new(false);
        connect_answer_edits(&buf, move |buf, edit| {
            if restoring.replace(true) {
                return;
            }
            let _ = save_answer(buf, &mut draft.borrow_mut(), edit);
            restoring.set(false);
        });
        buf.insert_at_cursor("原来的回答");
        let replace = |start, end, text: &str| {
            buf.select_range(&buf.iter_at_offset(start), &buf.iter_at_offset(end));
            buf.begin_user_action();
            buf.delete_selection(true, true);
            buf.insert_interactive_at_cursor(text, true);
            buf.end_user_action();
        };
        let check = |expected: &str| {
            assert_eq!(report.borrow().current(), expected);
            assert_eq!(buf.text(&buf.start_iter(), &buf.end_iter(), true), expected);
        };
        replace(0, 5, &"字".repeat(LIMIT + 1));
        check("原来的回答");
        replace(1, 3, &"字".repeat(LIMIT));
        check("原来的回答");
        buf.undo();
        check("原来的回答");
        buf.redo();
        check("原来的回答");
        replace(0, 2, "新");
        check("新的回答");
        buf.undo();
        check("原来的回答");
        buf.redo();
        check("新的回答");
        let full = "字".repeat(LIMIT);
        replace(0, 4, &full);
        check(&full);
        buf.insert_at_cursor("多");
        check(&full);
        buf.select_range(&buf.start_iter(), &buf.end_iter());
        buf.delete_selection(true, true);
        check("");
    }
}
