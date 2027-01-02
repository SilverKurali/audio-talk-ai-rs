use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config, DEFAULT_VIBE_CODING_CONTEXT, MAX_RECENT_CONTEXT_TURNS};
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::page_commands::CommandEditor;
use crate::viewmodel::{
    MAX_HOTWORDS, VIBE_CODING_HOTWORDS, VIBE_CODING_REPLACEMENTS, apply_accuracy_patch,
    apply_context_prompt_patch, apply_hotwords_patch, apply_replacements_patch,
    format_hotwords_multiline, format_replacements_text, merge_hotwords_text,
    merge_replacements_text, parse_hotwords_text, parse_replacements_text,
    parse_replacements_text_with_stats,
};
use crate::window::persist_config_mutation_serialized;

pub(crate) const HOTWORDS_PRESET_BTN_LABEL: &str = "+ Vibe Coding 词库";

pub(crate) struct AccuracyPage {
    pub nav_page: adw::NavigationPage,
    pub commands: Rc<CommandEditor>,
    pub(crate) projects: Rc<crate::page_projects::Projects>,
    pub context_subpage: adw::NavigationPage,
    pub hotwords_subpage: adw::NavigationPage,
    pub replacements_subpage: adw::NavigationPage,
    enable_ddc_row: adw::SwitchRow,
    tidy_text_row: adw::SwitchRow,
    resay_row: adw::SwitchRow,
    remember_row: adw::SwitchRow,
    recent_context_row: adw::SpinRow,
    context_nav_row: adw::ActionRow,
    hotwords_nav_row: adw::ActionRow,
    replacements_nav_row: adw::ActionRow,
    context_prompt_view: gtk4::TextView,
    hotwords_view: gtk4::TextView,
    hotwords_count_label: gtk4::Label,
    replacements_view: gtk4::TextView,
    replacements_count_label: gtk4::Label,
    suppress_signals: Cell<bool>,
    last_saved_prompt: RefCell<String>,
    last_saved_hotwords: RefCell<String>,
    last_saved_replacements: RefCell<String>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
}

impl AccuracyPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_open_commands: Rc<dyn Fn()>,
        on_open_projects: Rc<dyn Fn()>,
        on_open_context: Rc<dyn Fn()>,
        on_open_hotwords: Rc<dyn Fn()>,
        on_open_replacements: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let initial_cfg = state.current_config();

        // ── Root Page: 识别与词库 ────────────────────────────────────────
        let root_content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .build();

        let opt_group = adw::PreferencesGroup::builder()
            .title("语义与文本优化")
            .description("豆包 2.0 云端顺滑、本地口水词清理与连续对话上文记忆")
            .build();

        let enable_ddc_row = adw::SwitchRow::builder()
            .title("云端语义顺滑（去除口水词）")
            .subtitle("开启豆包 2.0 enable_ddc，自动去除「嗯、啊、那个」等语气词与口吃重复")
            .build();
        let tidy_text_row = adw::SwitchRow::builder()
            .title("本地句子整洁与术语校正")
            .subtitle("零延迟清理句首残留口水词、修正中英标点空格，并按热词表规范英文大小写")
            .build();
        let resay_row = adw::SwitchRow::builder()
            .title("重说纠错")
            .subtitle("说「切换到微蓝，Wayland」，就能修正刚才的词。成功纠正两次后，相同用法会自动改正。")
            .build();
        let remember_row = adw::SwitchRow::builder()
            .title("长期记住纠错")
            .subtitle(
                "在本机保存词对、用法、次数和项目名。关闭后清空含个人词条的记忆，只记到退出。",
            )
            .build();
        let forget_resay = gtk4::Button::builder()
            .label("清空纠错记忆")
            .tooltip_text("清除内置学习记录及项目词库，不影响全局替换表和语音上文")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        resay_row.add_suffix(&forget_resay);
        let recent_context_row = adw::SpinRow::builder()
            .title("上下文记忆轮数（dialog_ctx）")
            .subtitle("自动附带最近 N 条转写作为豆包 2.0 上文（0=关闭，推荐 5）")
            .adjustment(&gtk4::Adjustment::new(
                5.0,
                0.0,
                f64::from(MAX_RECENT_CONTEXT_TURNS),
                1.0,
                2.0,
                0.0,
            ))
            .digits(0)
            .build();
        let clear_ctx_btn = gtk4::Button::builder()
            .label("清空上文")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        recent_context_row.add_suffix(&clear_ctx_btn);

        opt_group.add(&enable_ddc_row);
        opt_group.add(&tidy_text_row);
        opt_group.add(&resay_row);
        opt_group.add(&remember_row);
        opt_group.add(&recent_context_row);
        root_content.append(&opt_group);

        let commands = CommandEditor::new(&initial_cfg.voice.commands);
        let editor_group = adw::PreferencesGroup::builder().title("口令与词库").build();
        let commands_nav_row = adw::ActionRow::builder()
            .title("自定义语音口令")
            .subtitle("改搭档称呼和整句口令，试试看会触发什么")
            .activatable(true)
            .build();
        commands_nav_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        commands_nav_row.connect_activated(move |_| on_open_commands());
        editor_group.add(&commands_nav_row);
        let projects = crate::page_projects::Projects::new(
            state.clone(),
            toast_overlay.clone(),
            tokio_handle.clone(),
        );
        let project_row = adw::ActionRow::builder()
            .title("项目词库")
            .subtitle("自动切换项目，查看候选、补词或删除个人词条")
            .activatable(true)
            .build();
        project_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        project_row.connect_activated(move |_| on_open_projects());
        editor_group.add(&project_row);

        let context_nav_row = adw::ActionRow::builder()
            .title("领域提示词")
            .activatable(true)
            .build();
        context_nav_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));

        let hotwords_nav_row = adw::ActionRow::builder()
            .title("热词词库")
            .activatable(true)
            .build();
        hotwords_nav_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));

        let replacements_nav_row = adw::ActionRow::builder()
            .title("纠错替换表")
            .activatable(true)
            .build();
        replacements_nav_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));

        editor_group.add(&context_nav_row);
        editor_group.add(&hotwords_nav_row);
        editor_group.add(&replacements_nav_row);
        root_content.append(&editor_group);

        let root_clamp = adw::Clamp::builder()
            .maximum_size(760)
            .child(&root_content)
            .build();
        let root_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&root_clamp)
            .build();
        let root_toolbar = adw::ToolbarView::new();
        root_toolbar.add_top_bar(&adw::HeaderBar::new());
        root_toolbar.set_content(Some(&root_scroller));

        let nav_page = adw::NavigationPage::builder()
            .tag("accuracy")
            .title("识别与词库")
            .child(&root_toolbar)
            .build();

        // ── Subpage 1: 领域提示词 ────────────────────────────────────────
        let ctx_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .vexpand(true)
            .build();

        let ctx_top = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let ctx_hint = gtk4::Label::builder()
            .label("描述你的口述场景与常用技术栈，会作为豆包 2.0 语境提示发送。")
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let reset_ctx_btn = gtk4::Button::builder()
            .label("恢复 Vibe Coding 默认")
            .css_classes(["flat"])
            .build();
        ctx_top.append(&ctx_hint);
        ctx_top.append(&reset_ctx_btn);
        ctx_box.append(&ctx_top);

        let context_prompt_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .build();
        let ctx_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(280)
            .vexpand(true)
            .css_classes(["card"])
            .child(&context_prompt_view)
            .build();
        ctx_box.append(&ctx_scroller);

        let ctx_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .vexpand(true)
            .child(&ctx_box)
            .build();
        let ctx_header = adw::HeaderBar::new();
        let save_ctx_btn = gtk4::Button::builder()
            .label("保存提示词")
            .css_classes(["suggested-action"])
            .build();
        ctx_header.pack_end(&save_ctx_btn);
        let ctx_toolbar = adw::ToolbarView::new();
        ctx_toolbar.add_top_bar(&ctx_header);
        ctx_toolbar.set_content(Some(&ctx_clamp));

        let context_subpage = adw::NavigationPage::builder()
            .tag("accuracy-context")
            .title("领域提示词")
            .child(&ctx_toolbar)
            .build();

        // ── Subpage 2: 热词词库 ──────────────────────────────────────────
        let hw_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .vexpand(true)
            .build();

        let hotwords_count_label = gtk4::Label::builder()
            .label(format!("已配置 0 / {MAX_HOTWORDS} 词"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        hw_box.append(&hotwords_count_label);

        let hw_actions = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .homogeneous(false)
            .column_spacing(8)
            .row_spacing(6)
            .max_children_per_line(6)
            .build();
        let vibe_preset_btn = gtk4::Button::builder()
            .label(HOTWORDS_PRESET_BTN_LABEL)
            .css_classes(["suggested-action"])
            .build();
        let normalize_hw_btn = gtk4::Button::builder()
            .label("去重整理")
            .css_classes(["flat"])
            .build();
        let import_hw_btn = gtk4::Button::builder()
            .label("导入 .txt")
            .css_classes(["flat"])
            .build();
        let export_hw_btn = gtk4::Button::builder()
            .label("导出 .txt")
            .css_classes(["flat"])
            .build();

        hw_actions.insert(&vibe_preset_btn, -1);
        hw_actions.insert(&normalize_hw_btn, -1);
        hw_actions.insert(&import_hw_btn, -1);
        hw_actions.insert(&export_hw_btn, -1);
        hw_box.append(&hw_actions);

        let hw_hint = gtk4::Label::builder()
            .label("每行一个热词（支持中英文、逗号分隔与 # 注释行），最高支持 5000 词。")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        hw_box.append(&hw_hint);

        let hotwords_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .css_classes(["monospace"])
            .build();
        let hw_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(300)
            .vexpand(true)
            .css_classes(["card"])
            .child(&hotwords_view)
            .build();
        hw_box.append(&hw_scroller);

        let hw_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .vexpand(true)
            .child(&hw_box)
            .build();
        let hw_header = adw::HeaderBar::new();
        let save_hw_btn = gtk4::Button::builder()
            .label("保存热词")
            .css_classes(["suggested-action"])
            .build();
        hw_header.pack_end(&save_hw_btn);
        let hw_toolbar = adw::ToolbarView::new();
        hw_toolbar.add_top_bar(&hw_header);
        hw_toolbar.set_content(Some(&hw_clamp));

        let hotwords_subpage = adw::NavigationPage::builder()
            .tag("accuracy-hotwords")
            .title("热词词库")
            .child(&hw_toolbar)
            .build();

        // ── Subpage 3: 纠错替换表 ────────────────────────────────────────
        let rp_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_top(16)
            .margin_bottom(24)
            .margin_start(18)
            .margin_end(18)
            .vexpand(true)
            .build();

        let replacements_count_label = gtk4::Label::builder()
            .label("已配置 0 条规则")
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        rp_box.append(&replacements_count_label);

        let rp_actions = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let import_dev_rp_btn = gtk4::Button::builder()
            .label("导入常用开发纠错")
            .build();
        let dedup_rp_btn = gtk4::Button::builder()
            .label("去重整理")
            .css_classes(["flat"])
            .build();
        rp_actions.append(&import_dev_rp_btn);
        rp_actions.append(&dedup_rp_btn);
        rp_box.append(&rp_actions);

        let rp_hint = gtk4::Label::builder()
            .label("每行一条规则，格式为 原文 => 替换后（也支持 ->，# 注释与空行自动忽略）。按最长原文单遍替换，对所有 16 种语音引擎生效。")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        rp_box.append(&rp_hint);

        let replacements_view = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .css_classes(["monospace"])
            .build();
        let rp_scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(300)
            .vexpand(true)
            .css_classes(["card"])
            .child(&replacements_view)
            .build();
        rp_box.append(&rp_scroller);

        let rp_clamp = adw::Clamp::builder()
            .maximum_size(820)
            .vexpand(true)
            .child(&rp_box)
            .build();
        let rp_header = adw::HeaderBar::new();
        let save_rp_btn = gtk4::Button::builder()
            .label("保存替换表")
            .css_classes(["suggested-action"])
            .build();
        rp_header.pack_end(&save_rp_btn);
        let rp_toolbar = adw::ToolbarView::new();
        rp_toolbar.add_top_bar(&rp_header);
        rp_toolbar.set_content(Some(&rp_clamp));

        let replacements_subpage = adw::NavigationPage::builder()
            .tag("accuracy-replacements")
            .title("纠错替换表")
            .child(&rp_toolbar)
            .build();

        let initial_hotwords_text = format_hotwords_multiline(&initial_cfg.voice.hotwords);
        let initial_replacements_text =
            format_replacements_text(&initial_cfg.voice.replacements);
        let page = Rc::new(Self {
            nav_page,
            commands,
            projects,
            context_subpage,
            hotwords_subpage,
            replacements_subpage,
            enable_ddc_row,
            tidy_text_row,
            resay_row,
            remember_row,
            recent_context_row,
            context_nav_row,
            hotwords_nav_row,
            replacements_nav_row,
            context_prompt_view,
            hotwords_view,
            hotwords_count_label,
            replacements_view,
            replacements_count_label,
            suppress_signals: Cell::new(false),
            last_saved_prompt: RefCell::new(initial_cfg.voice.context_prompt.clone()),
            last_saved_hotwords: RefCell::new(initial_hotwords_text.clone()),
            last_saved_replacements: RefCell::new(initial_replacements_text.clone()),
            state,
            config_path,
            key_path,
            config_save_lock,
            toast_overlay,
            tokio_handle,
        });

        page.context_prompt_view
            .buffer()
            .set_text(&initial_cfg.voice.context_prompt);
        page.hotwords_view
            .buffer()
            .set_text(&initial_hotwords_text);
        page.replacements_view
            .buffer()
            .set_text(&initial_replacements_text);
        page.apply_config_to_widgets(&initial_cfg);

        let weak = Rc::downgrade(&page);
        page.commands.save.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            let commands = page.commands.values();
            page.persist_mutation(
                move |current| {
                    commands.compile()?;
                    let mut next = current.clone();
                    next.voice.commands = commands;
                    Ok(next)
                },
                Some("语音口令已保存，下次录音生效".into()),
            );
        });

        let weak = Rc::downgrade(&page);
        page.projects.apply.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            let (enabled, pinned) = page.projects.settings();
            page.persist_mutation(
                move |current| {
                    if !ata_core::project::valid_project(&pinned) {
                        return Err("项目名请用不超过 48 字的短名称，字母或汉字开头，不要填路径或敏感信息。".into());
                    }
                    let mut next = current.clone();
                    next.voice.project_memory = enabled;
                    next.voice.pinned_project = pinned;
                    Ok(next)
                },
                Some("已保存词库范围，下次录音生效".into()),
            );
        });

        // Navigation row triggers.
        page.context_nav_row.connect_activated(move |_| {
            (on_open_context)();
        });
        page.hotwords_nav_row.connect_activated(move |_| {
            (on_open_hotwords)();
        });
        page.replacements_nav_row.connect_activated(move |_| {
            (on_open_replacements)();
        });

        // Root switches & spin auto-save.
        {
            let p = Rc::clone(&page);
            page.enable_ddc_row.connect_active_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_accuracy_toggles();
                }
            });
        }
        {
            let p = Rc::clone(&page);
            page.tidy_text_row.connect_active_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_accuracy_toggles();
                }
            });
        }
        for (row, lifetime) in [(&page.resay_row, false), (&page.remember_row, true)] {
            let weak = Rc::downgrade(&page);
            row.connect_active_notify(move |row| {
                let Some(p) = weak.upgrade() else { return };
                if p.suppress_signals.get() { return; }
                let active = row.is_active();
                let row = row.clone();
                glib::spawn_future_local(async move {
                    if !p.state.word_list().is_empty() && !crate::desk_widgets::confirm(
                        &row, "重置纠错记忆？",
                        "更改记忆方式会移除当前项目词库和通用词库里的个人词条。只想暂时停用项目识别时，可在项目词库里关闭按项目区分。", "重置并继续",
                    ).await {
                        p.apply_config_to_widgets(&p.state.current_config());
                        return;
                    }
                    p.persist_mutation(
                        move |current| {
                            let mut next = current.clone();
                            if lifetime { next.voice.remember_resay = active; }
                            else { next.voice.resay = active; }
                            Ok(next)
                        },
                        None,
                    );
                });
            });
        }
        {
            let state = page.state.clone();
            let toast = page.toast_overlay.clone();
            let runtime = page.tokio_handle.clone();
            forget_resay.connect_clicked(move |button| {
                let state = state.clone();
                let toast = toast.clone();
                let button = button.clone();
                button.set_sensitive(false);
                let runtime = runtime.clone();
                glib::MainContext::default().spawn_local(async move {
                    if !crate::desk_widgets::confirm(
                        &button, "清空纠错记忆？",
                        "会移除所有项目和通用词库里的手动词条、候选和已学会的词。全局替换表不受影响。", "清空",
                    ).await {
                        button.set_sensitive(true);
                        return;
                    }
                    let result = runtime.spawn_blocking(move || state.clear_resay());
                    let message = if matches!(result.await, Ok(true)) {
                        "已清空重说纠错记忆"
                    } else {
                        "无法清除本地记录，请检查状态目录权限"
                    };
                    toast.add_toast(adw::Toast::new(message));
                    button.set_sensitive(true);
                });
            });
        }
        {
            let p = Rc::clone(&page);
            page.recent_context_row.connect_value_notify(move |_| {
                if !p.suppress_signals.get() {
                    p.persist_accuracy_toggles();
                }
            });
        }
        {
            let p = Rc::clone(&page);
            clear_ctx_btn.connect_clicked(move |_| {
                p.state.clear_recent_transcriptions();
                p.toast_overlay
                    .add_toast(adw::Toast::new("已清空本次对话上文记忆"));
            });
        }

        // Context prompt subpage actions.
        {
            let p = Rc::clone(&page);
            reset_ctx_btn.connect_clicked(move |_| {
                p.context_prompt_view
                    .buffer()
                    .set_text(DEFAULT_VIBE_CODING_CONTEXT);
                p.persist_context_prompt("已恢复 Vibe Coding 默认领域提示并生效");
            });
        }
        {
            let p = Rc::clone(&page);
            save_ctx_btn.connect_clicked(move |_| {
                p.persist_context_prompt("领域提示词已保存并生效");
            });
        }

        // Hotwords subpage actions.
        {
            let p = Rc::clone(&page);
            page.hotwords_view.buffer().connect_changed(move |_| {
                p.refresh_hotwords_count();
            });
        }
        {
            let p = Rc::clone(&page);
            vibe_preset_btn.connect_clicked(move |_| {
                let current = text_view_content(&p.hotwords_view);
                let (merged, added) = merge_hotwords_text(&current, VIBE_CODING_HOTWORDS);
                let total = parse_hotwords_text(&merged).len();
                p.hotwords_view.buffer().set_text(&merged);
                p.refresh_hotwords_count();
                let toast = if added > 0 {
                    format!("已新增 {added} 个 Vibe Coding 热词（共 {total} 词）并生效")
                } else {
                    format!("Vibe Coding 词库已在当前热词中（共 {total} 词）")
                };
                p.persist_hotwords(&toast);
            });
        }
        {
            let p = Rc::clone(&page);
            normalize_hw_btn.connect_clicked(move |_| {
                let words = parse_hotwords_text(&text_view_content(&p.hotwords_view));
                let formatted = format_hotwords_multiline(&words);
                p.hotwords_view.buffer().set_text(&formatted);
                p.refresh_hotwords_count();
                p.persist_hotwords(&format!("已去重整理热词词库（共 {} 词）并生效", words.len()));
            });
        }
        {
            let p = Rc::clone(&page);
            let win_ref = parent_window.clone();
            import_hw_btn.connect_clicked(move |_| {
                trigger_hotwords_import(&p, &win_ref);
            });
        }
        {
            let p = Rc::clone(&page);
            let win_ref = parent_window;
            export_hw_btn.connect_clicked(move |_| {
                trigger_hotwords_export(&p, &win_ref);
            });
        }
        {
            let p = Rc::clone(&page);
            save_hw_btn.connect_clicked(move |_| {
                let count = parse_hotwords_text(&text_view_content(&p.hotwords_view)).len();
                p.persist_hotwords(&format!("热词词库已保存（共 {count} 词）"));
            });
        }

        // Replacements subpage actions.
        {
            let p = Rc::clone(&page);
            page.replacements_view.buffer().connect_changed(move |_| {
                p.refresh_replacements_count();
            });
        }
        {
            let p = Rc::clone(&page);
            import_dev_rp_btn.connect_clicked(move |_| {
                let current = text_view_content(&p.replacements_view);
                let (_, skipped) = parse_replacements_text_with_stats(&current);
                let (merged, added) = merge_replacements_text(&current, VIBE_CODING_REPLACEMENTS);
                let total = parse_replacements_text(&merged).len();
                p.replacements_view.buffer().set_text(&merged);
                p.refresh_replacements_count();
                let toast = if skipped > 0 {
                    format!(
                        "已保存 {total} 条替换规则（跳过 {skipped} 行格式无效内容，请使用 原文 => 替换后）"
                    )
                } else if added > 0 {
                    format!("已导入 {added} 条常用开发纠错（共 {total} 条）并生效")
                } else {
                    format!("常用开发纠错已在当前规则中（共 {total} 条）")
                };
                p.persist_replacements(&toast);
            });
        }
        {
            let p = Rc::clone(&page);
            dedup_rp_btn.connect_clicked(move |_| {
                let current = text_view_content(&p.replacements_view);
                let (items, skipped) = parse_replacements_text_with_stats(&current);
                let formatted = format_replacements_text(&items);
                p.replacements_view.buffer().set_text(&formatted);
                p.refresh_replacements_count();
                let toast = if skipped > 0 {
                    format!(
                        "已保存 {} 条替换规则（跳过 {skipped} 行格式无效内容，请使用 原文 => 替换后）",
                        items.len()
                    )
                } else {
                    format!("已去重整理纠错替换表（共 {} 条）并生效", items.len())
                };
                p.persist_replacements(&toast);
            });
        }
        {
            let p = Rc::clone(&page);
            save_rp_btn.connect_clicked(move |_| {
                let count = parse_replacements_text(&text_view_content(&p.replacements_view)).len();
                p.persist_replacements(&format!("纠错替换表已保存（共 {count} 条）"));
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.suppress_signals.set(true);
        self.commands.apply_saved(&cfg.voice.commands);
        self.projects.sync(&cfg.voice);
        self.enable_ddc_row.set_active(cfg.voice.enable_ddc);
        self.tidy_text_row.set_active(cfg.voice.tidy_text);
        self.resay_row.set_active(cfg.voice.resay);
        self.remember_row.set_sensitive(cfg.voice.resay);
        self.remember_row.set_active(cfg.voice.remember_resay);
        let turns = f64::from(
            cfg.voice
                .recent_context_turns
                .clamp(0, MAX_RECENT_CONTEXT_TURNS),
        );
        if (self.recent_context_row.value() - turns).abs() > f64::EPSILON {
            self.recent_context_row.set_value(turns);
        }

        if *self.last_saved_prompt.borrow() != cfg.voice.context_prompt {
            self.context_prompt_view
                .buffer()
                .set_text(&cfg.voice.context_prompt);
            *self.last_saved_prompt.borrow_mut() = cfg.voice.context_prompt.clone();
        }

        let formatted_hw = format_hotwords_multiline(&cfg.voice.hotwords);
        if *self.last_saved_hotwords.borrow() != formatted_hw {
            self.hotwords_view.buffer().set_text(&formatted_hw);
            *self.last_saved_hotwords.borrow_mut() = formatted_hw;
        }

        let formatted_rp = format_replacements_text(&cfg.voice.replacements);
        if *self.last_saved_replacements.borrow() != formatted_rp {
            self.replacements_view.buffer().set_text(&formatted_rp);
            *self.last_saved_replacements.borrow_mut() = formatted_rp;
        }

        self.refresh_summary_subtitles(cfg);
        self.refresh_hotwords_count();
        self.refresh_replacements_count();
        self.suppress_signals.set(false);
    }

    fn refresh_summary_subtitles(&self, cfg: &Config) {
        let prompt_chars = cfg.voice.context_prompt.trim().chars().count();
        if prompt_chars == 0 {
            self.context_nav_row.set_subtitle("当前未填写，点击编辑领域背景提示词");
        } else {
            self.context_nav_row
                .set_subtitle(&format!("已配置 {prompt_chars} 字领域语境提示"));
        }

        let hw_count = cfg.voice.hotwords.len();
        self.hotwords_nav_row
            .set_subtitle(&format!("已配置 {hw_count} / {MAX_HOTWORDS} 个热词"));

        let rp_count = cfg.voice.replacements.len();
        if rp_count == 0 {
            self.replacements_nav_row
                .set_subtitle("未配置，点击添加常见误识别纠错或快捷词组");
        } else {
            self.replacements_nav_row
                .set_subtitle(&format!("已配置 {rp_count} 条自定义替换（如 AS2 -> ASR）"));
        }
    }

    fn refresh_hotwords_count(&self) {
        let count = parse_hotwords_text(&text_view_content(&self.hotwords_view)).len();
        self.hotwords_count_label
            .set_text(&format!("已配置 {count} / {MAX_HOTWORDS} 词"));
    }

    fn refresh_replacements_count(&self) {
        let count = parse_replacements_text(&text_view_content(&self.replacements_view)).len();
        self.replacements_count_label
            .set_text(&format!("已配置 {count} 条规则"));
    }

    fn persist_accuracy_toggles(self: &Rc<Self>) {
        let enable_ddc = self.enable_ddc_row.is_active();
        let tidy_text = self.tidy_text_row.is_active();
        let turns = self.recent_context_row.value().round() as i32;
        self.persist_mutation(
            move |current| Ok(apply_accuracy_patch(current, enable_ddc, tidy_text, turns)),
            None,
        );
    }

    fn persist_context_prompt(self: &Rc<Self>, toast_msg: &str) {
        let prompt = text_view_content(&self.context_prompt_view);
        *self.last_saved_prompt.borrow_mut() = prompt.trim().to_string();
        self.persist_mutation(
            move |current| Ok(apply_context_prompt_patch(current, &prompt)),
            Some(toast_msg.to_string()),
        );
    }

    fn persist_hotwords(self: &Rc<Self>, toast_msg: &str) {
        let raw = text_view_content(&self.hotwords_view);
        let normalized = format_hotwords_multiline(&parse_hotwords_text(&raw));
        *self.last_saved_hotwords.borrow_mut() = normalized;
        self.persist_mutation(
            move |current| Ok(apply_hotwords_patch(current, &raw)),
            Some(toast_msg.to_string()),
        );
    }

    fn persist_replacements(self: &Rc<Self>, toast_msg: &str) {
        let raw = text_view_content(&self.replacements_view);
        let (items, skipped) = parse_replacements_text_with_stats(&raw);
        let normalized = format_replacements_text(&items);
        let final_toast = if skipped > 0 {
            format!(
                "已保存 {} 条替换规则（跳过 {skipped} 行格式无效内容，请使用 原文 => 替换后）",
                items.len()
            )
        } else {
            toast_msg.to_string()
        };
        if raw != normalized {
            self.suppress_signals.set(true);
            self.replacements_view.buffer().set_text(&normalized);
            self.suppress_signals.set(false);
            self.refresh_replacements_count();
        }
        *self.last_saved_replacements.borrow_mut() = normalized;
        self.persist_mutation(
            move |current| Ok(apply_replacements_patch(current, items)),
            Some(final_toast),
        );
    }

    fn persist_mutation<F>(self: &Rc<Self>, mutate: F, success_toast: Option<String>)
    where
        F: FnOnce(&Config) -> Result<Config, String> + Send + 'static,
    {
        let state = Arc::clone(&self.state);
        let cfg_path = self.config_path.clone();
        let key_path = self.key_path.clone();
        let save_lock = Arc::clone(&self.config_save_lock);
        let (tx, rx) = async_channel::bounded(1);

        self.tokio_handle.spawn(async move {
            let res =
                persist_config_mutation_serialized(state, cfg_path, key_path, save_lock, mutate, None)
                    .await;
            let _ = tx.send(res).await;
        });

        let toasts = self.toast_overlay.clone();
        let page_ref = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            if let Ok(res) = rx.recv().await {
                match res {
                    Ok(Some(warning)) => toasts.add_toast(adw::Toast::new(&warning)),
                    Ok(None) => {
                        if let Some(msg) = success_toast {
                            toasts.add_toast(adw::Toast::new(&msg));
                        }
                    }
                    Err(err) => {
                        page_ref.apply_config_to_widgets(&page_ref.state.current_config());
                        toasts.add_toast(adw::Toast::new(&err));
                    }
                }
            }
        });
    }
}

fn text_view_content(tv: &gtk4::TextView) -> String {
    let buf = tv.buffer();
    buf.text(&buf.start_iter(), &buf.end_iter(), false)
        .to_string()
}

fn trigger_hotwords_import(page: &Rc<AccuracyPage>, parent: &adw::ApplicationWindow) {
    let dialog = gtk4::FileDialog::builder()
        .title("导入热词词库 (.txt)")
        .build();
    let page_ref = Rc::clone(page);
    let toasts = page.toast_overlay.clone();
    let handle = page.tokio_handle.clone();

    dialog.open(Some(parent), gio::Cancellable::NONE, move |res| {
        let Ok(file) = res else {
            return;
        };
        let Some(path) = file.path() else {
            toasts.add_toast(adw::Toast::new("仅支持从本地文件系统导入热词文件"));
            return;
        };
        let (tx, rx) = async_channel::bounded(1);
        let src = path.clone();
        handle.spawn_blocking(move || {
            let read_res = std::fs::read_to_string(&src).map_err(|e| e.to_string());
            let _ = tx.send_blocking(read_res);
        });
        let page_done = Rc::clone(&page_ref);
        let toasts_done = toasts.clone();
        glib::MainContext::default().spawn_local(async move {
            match rx.recv().await {
                Ok(Ok(content)) => {
                    let current = text_view_content(&page_done.hotwords_view);
                    let (merged, added) = merge_hotwords_text(&current, &[content.as_str()]);
                    let total = parse_hotwords_text(&merged).len();
                    page_done.hotwords_view.buffer().set_text(&merged);
                    page_done.refresh_hotwords_count();
                    page_done.persist_hotwords(&format!(
                        "已导入 {added} 个新热词（共 {total} 词）并生效"
                    ));
                }
                Ok(Err(err)) => {
                    toasts_done.add_toast(adw::Toast::new(&format!("导入热词失败：{err}")));
                }
                Err(_) => {
                    toasts_done.add_toast(adw::Toast::new("导入热词任务异常中止"));
                }
            }
        });
    });
}

fn trigger_hotwords_export(page: &Rc<AccuracyPage>, parent: &adw::ApplicationWindow) {
    let dialog = gtk4::FileDialog::builder()
        .title("导出热词词库 (.txt)")
        .initial_name("koe-hotwords.txt")
        .build();
    let words = parse_hotwords_text(&text_view_content(&page.hotwords_view));
    let payload = if words.is_empty() {
        "# Koe hotwords dictionary (one term per line)\n".to_string()
    } else {
        format!(
            "# Koe hotwords dictionary (one term per line)\n{}\n",
            format_hotwords_multiline(&words)
        )
    };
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
        let (tx, rx) = async_channel::bounded(1);
        let dest = path.clone();
        let data = payload.clone();
        handle.spawn_blocking(move || {
            let write_res = std::fs::write(&dest, data).map_err(|e| e.to_string());
            let _ = tx.send_blocking(write_res);
        });
        let toasts_done = toasts.clone();
        glib::MainContext::default().spawn_local(async move {
            match rx.recv().await {
                Ok(Ok(())) => {
                    toasts_done.add_toast(adw::Toast::new(&format!(
                        "已导出 {} 个热词到 {}",
                        words.len(),
                        path.display()
                    )));
                }
                Ok(Err(err)) => {
                    toasts_done.add_toast(adw::Toast::new(&format!("导出热词失败：{err}")));
                }
                Err(_) => {
                    toasts_done.add_toast(adw::Toast::new("导出热词任务异常中止"));
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotwords_preset_button_label_is_concise_for_compact_layouts() {
        assert_eq!(HOTWORDS_PRESET_BTN_LABEL, "+ Vibe Coding 词库");
        assert!(HOTWORDS_PRESET_BTN_LABEL.chars().count() <= 18);
    }
}
