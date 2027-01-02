use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ata_core::{AppState, Config};
use ata_wayland::DoctorReport;
use gtk4::{gio, glib, prelude::*};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio_util::sync::CancellationToken;

use crate::page_doctor::copy_text_to_clipboard;
use crate::updater::{
    CURRENT_VERSION, DownloadProgress, DownloadStage, KOE_COPYLITE_REPO_URL, KOE_ISSUES_URL,
    KOE_REPO_URL, ReleaseAssetInfo, ReleaseManifest, UpdateCheckResult, check_for_update,
    download_and_verify_update, format_system_info_markdown, host_os_pretty_name,
    updates_cache_dir,
};
use crate::viewmodel::apply_about_update_patch;
use crate::window::persist_config_mutation_serialized;

fn ensure_about_css() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let Some(display) = gtk4::gdk::Display::default() else {
            return;
        };
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(
            ".koe-about-version-pill { \
                background-color: alpha(@accent_bg_color, 0.14); \
                color: @accent_color; \
                border-radius: 999px; \
                padding: 4px 12px; \
                font-weight: 600; \
            } \
            @keyframes koe-antigravity-bob { \
                0% { transform: translateY(0px); } \
                50% { transform: translateY(-8px); } \
                100% { transform: translateY(0px); } \
            } \
            .koe-antigravity-float { \
                animation: koe-antigravity-bob 2.8s ease-in-out infinite; \
            } \
            .koe-antigravity-pill { \
                background-color: alpha(@accent_bg_color, 0.12); \
                color: @accent_color; \
                border-radius: 999px; \
                padding: 4px 12px; \
                font-weight: 600; \
            }",
        );
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

fn format_bytes_human(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", (bytes as f64) / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KiB", (bytes as f64) / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn open_external_uri(parent: &adw::ApplicationWindow, url: &str) {
    let launcher = gtk4::UriLauncher::new(url);
    launcher.launch(Some(parent), gio::Cancellable::NONE, |_| {});
}

pub(crate) struct AboutPage {
    pub nav_page: adw::NavigationPage,
    update_status_row: adw::ActionRow,
    check_btn: gtk4::Button,
    download_btn: gtk4::Button,
    install_btn: gtk4::Button,
    open_dir_btn: gtk4::Button,
    open_release_btn: gtk4::Button,
    progress_box: gtk4::Box,
    progress_label: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    notes_expander: adw::ExpanderRow,
    notes_label: gtk4::Label,
    auto_check_row: adw::SwitchRow,

    checking: Cell<bool>,
    downloading: Cell<bool>,
    suppress_signals: Cell<bool>,
    latest_manifest: RefCell<Option<ReleaseManifest>>,
    matching_asset: RefCell<Option<ReleaseAssetInfo>>,
    verified_rpm_path: RefCell<Option<PathBuf>>,
    download_cancel: RefCell<Option<CancellationToken>>,
    last_doctor: RefCell<Option<DoctorReport>>,

    state: Arc<AppState>,
    config_path: PathBuf,
    key_path: Option<PathBuf>,
    config_save_lock: Arc<tokio::sync::Mutex<()>>,
    parent_window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    tokio_handle: tokio::runtime::Handle,
    on_update_badge: Rc<dyn Fn(bool)>,
}

impl AboutPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: Arc<AppState>,
        initial_doctor: &DoctorReport,
        config_path: PathBuf,
        key_path: Option<PathBuf>,
        config_save_lock: Arc<tokio::sync::Mutex<()>>,
        parent_window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        tokio_handle: tokio::runtime::Handle,
        on_update_badge: Rc<dyn Fn(bool)>,
    ) -> Rc<Self> {
        ensure_about_css();

        let outer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(22)
            .margin_top(36)
            .margin_bottom(32)
            .margin_start(18)
            .margin_end(18)
            .build();

        // ── Pyramid Hero Header (Centered Icon -> Name -> Version -> Subtitle -> SysInfo) ──
        let hero = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .halign(gtk4::Align::Center)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(8)
            .build();

        let app_icon = gtk4::Image::builder()
            .icon_name("org.silverkurali.Koe")
            .pixel_size(96)
            .halign(gtk4::Align::Center)
            .build();
        let app_title = gtk4::Label::builder()
            .label("Koe")
            .css_classes(["title-1"])
            .halign(gtk4::Align::Center)
            .margin_top(4)
            .build();
        let version_pill = gtk4::Label::builder()
            .label(format!("v{CURRENT_VERSION} · {}", host_os_pretty_name()))
            .css_classes(["caption", "koe-about-version-pill"])
            .halign(gtk4::Align::Center)
            .build();
        let app_desc = gtk4::Label::builder()
            .label("面向 Fedora GNOME Wayland 的原生中文语音输入与极简剪贴板")
            .css_classes(["dim-label"])
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .halign(gtk4::Align::Center)
            .margin_top(2)
            .build();

        let antigravity_pill = gtk4::Label::builder()
            .label("反重力猫猫守护中 · Antigravity x SilverKurali")
            .css_classes(["caption", "koe-antigravity-pill"])
            .halign(gtk4::Align::Center)
            .margin_top(2)
            .visible(false)
            .build();

        let copy_sys_content = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        copy_sys_content.append(&gtk4::Image::from_icon_name("edit-copy-symbolic"));
        copy_sys_content.append(&gtk4::Label::new(Some("复制系统信息")));
        let copy_sys_btn = gtk4::Button::builder()
            .child(&copy_sys_content)
            .halign(gtk4::Align::Center)
            .margin_top(8)
            .css_classes(["pill"])
            .tooltip_text("复制系统版本与环境诊断摘要，方便反馈问题")
            .build();

        hero.append(&app_icon);
        hero.append(&app_title);
        hero.append(&version_pill);
        hero.append(&app_desc);
        hero.append(&antigravity_pill);
        hero.append(&copy_sys_btn);
        outer.append(&hero);

        // Subtle hidden Easter egg: clicking the 96px icon 5 times toggles Antigravity mode.
        {
            let click_ctrl = gtk4::GestureClick::new();
            let click_count = Rc::new(Cell::new(0u8));
            let active = Rc::new(Cell::new(false));
            let icon_ref = app_icon.clone();
            let pill_ref = antigravity_pill.clone();
            let toasts_ref = toast_overlay.clone();
            click_ctrl.connect_pressed(move |_, _, _, _| {
                let next = click_count.get().saturating_add(1);
                if next < 5 {
                    click_count.set(next);
                    return;
                }
                click_count.set(0);
                let next_active = !active.get();
                active.set(next_active);
                if next_active {
                    icon_ref.add_css_class("koe-antigravity-float");
                    pill_ref.set_visible(true);
                    toasts_ref.add_toast(adw::Toast::new(
                        "喵~ 已激活反重力猫猫彩蛋（再点 5 次关闭）",
                    ));
                } else {
                    icon_ref.remove_css_class("koe-antigravity-float");
                    pill_ref.set_visible(false);
                    toasts_ref.add_toast(adw::Toast::new("反重力模式已收起"));
                }
            });
            app_icon.add_controller(click_ctrl);
        }

        // ── Group 1: 软件更新 ────────────────────────────────────────────
        let update_group = adw::PreferencesGroup::builder()
            .title("软件更新")
            .description("通过 Cloudflare 边缘节点加速检测与下载，强校验 Ed25519 签名与 SHA-256")
            .build();

        let update_status_row = adw::ActionRow::builder()
            .title("检查更新")
            .subtitle(format!("当前版本 v{CURRENT_VERSION}"))
            .use_markup(false)
            .build();

        let btn_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk4::Align::Center)
            .build();

        let check_btn = gtk4::Button::builder()
            .label("检查更新")
            .valign(gtk4::Align::Center)
            .build();
        let download_btn = gtk4::Button::builder()
            .label("下载新版")
            .valign(gtk4::Align::Center)
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        let install_btn = gtk4::Button::builder()
            .label("安装更新")
            .valign(gtk4::Align::Center)
            .css_classes(["suggested-action"])
            .visible(false)
            .build();
        let open_dir_btn = gtk4::Button::builder()
            .label("打开目录")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .visible(false)
            .build();
        let open_release_btn = gtk4::Button::builder()
            .label("前往发布页")
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .visible(false)
            .build();

        btn_box.append(&open_release_btn);
        btn_box.append(&open_dir_btn);
        btn_box.append(&download_btn);
        btn_box.append(&install_btn);
        btn_box.append(&check_btn);
        update_status_row.add_suffix(&btn_box);
        update_group.add(&update_status_row);

        // Release notes collapsible row (revealed when a newer version has release notes).
        let notes_expander = adw::ExpanderRow::builder()
            .title("发行说明")
            .subtitle("展开查看新版本变更内容")
            .visible(false)
            .build();
        let notes_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .margin_top(10)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .css_classes(["dim-label"])
            .build();
        notes_expander.add_row(&notes_label);
        update_group.add(&notes_expander);

        let auto_check_row = adw::SwitchRow::builder()
            .title("启动时静默检查更新")
            .subtitle("后台每 24 小时静默检测一次新版本，仅在侧边栏亮起柔和圆点提示")
            .build();
        update_group.add(&auto_check_row);

        // Download progress strip (revealed only during active download / verification).
        let progress_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(4)
            .visible(false)
            .build();
        let progress_top = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        let progress_label = gtk4::Label::builder()
            .label("准备下载…")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "dim-label"])
            .build();
        let cancel_download_btn = gtk4::Button::builder()
            .label("取消")
            .css_classes(["flat"])
            .build();
        progress_top.append(&progress_label);
        progress_top.append(&cancel_download_btn);
        let progress_bar = gtk4::ProgressBar::builder().hexpand(true).build();
        progress_box.append(&progress_top);
        progress_box.append(&progress_bar);
        update_group.add(&progress_box);

        outer.append(&update_group);

        // ── Group 2: 项目与支持 ──────────────────────────────────────────
        let links_group = adw::PreferencesGroup::builder()
            .title("项目与支持")
            .build();

        let make_link_row = |title: &str, subtitle: &str, url: &'static str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .activatable(true)
                .use_markup(false)
                .build();
            row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
            let win_ref = parent_window.clone();
            row.connect_activated(move |_| open_external_uri(&win_ref, url));
            row
        };

        links_group.add(&make_link_row(
            "Koe 仓库主页",
            "github.com/SilverKurali/koe",
            KOE_REPO_URL,
        ));
        links_group.add(&make_link_row(
            "KOE-CopyLite 独立剪贴板组件",
            "github.com/SilverKurali/KOE-CopyLite",
            KOE_COPYLITE_REPO_URL,
        ));
        links_group.add(&make_link_row(
            "反馈问题与建议 (Issues)",
            "提交 Bug 报告或功能建议（可先点击上方复制系统信息）",
            KOE_ISSUES_URL,
        ));
        outer.append(&links_group);

        // ── Group 3: 作者与许可 ──────────────────────────────────────────
        let credits_group = adw::PreferencesGroup::builder()
            .title("作者与许可")
            .build();

        let author_row = adw::ActionRow::builder()
            .title("作者")
            .use_markup(false)
            .build();
        author_row.add_suffix(
            &gtk4::Label::builder()
                .label("SilverKurali")
                .css_classes(["dim-label"])
                .build(),
        );
        let license_row = adw::ActionRow::builder()
            .title("许可协议")
            .subtitle("Koe & KOE-CopyLite (LicenseRef-Koe-Strict-NC-2.0)")
            .use_markup(false)
            .build();
        let stack_row = adw::ActionRow::builder()
            .title("核心技术")
            .subtitle("Rust · GTK4 · Libadwaita · PipeWire · GNOME Portal v2")
            .use_markup(false)
            .build();

        credits_group.add(&author_row);
        credits_group.add(&license_row);
        credits_group.add(&stack_row);
        outer.append(&credits_group);

        let clamp = adw::Clamp::builder()
            .maximum_size(600)
            .child(&outer)
            .build();
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&scroller));

        let nav_page = adw::NavigationPage::builder()
            .tag("about")
            .title("关于")
            .child(&toolbar)
            .build();

        let initial_cfg = state.current_config();
        let page = Rc::new(Self {
            nav_page,
            update_status_row,
            check_btn: check_btn.clone(),
            download_btn: download_btn.clone(),
            install_btn: install_btn.clone(),
            open_dir_btn: open_dir_btn.clone(),
            open_release_btn: open_release_btn.clone(),
            progress_box,
            progress_label,
            progress_bar,
            notes_expander,
            notes_label,
            auto_check_row,
            checking: Cell::new(false),
            downloading: Cell::new(false),
            suppress_signals: Cell::new(false),
            latest_manifest: RefCell::new(None),
            matching_asset: RefCell::new(None),
            verified_rpm_path: RefCell::new(None),
            download_cancel: RefCell::new(None),
            last_doctor: RefCell::new(Some(initial_doctor.clone())),
            state,
            config_path,
            key_path,
            config_save_lock,
            parent_window,
            toast_overlay,
            tokio_handle,
            on_update_badge,
        });

        page.apply_config_to_widgets(&initial_cfg);

        // Copy system info button.
        {
            let p = Rc::clone(&page);
            copy_sys_btn.connect_clicked(move |_| {
                let md = format_system_info_markdown(p.last_doctor.borrow().as_ref());
                copy_text_to_clipboard(&md, &p.tokio_handle);
                p.toast_overlay
                    .add_toast(adw::Toast::new("已复制系统诊断信息"));
            });
        }

        // Auto-check toggle persistence.
        {
            let p = Rc::clone(&page);
            page.auto_check_row.connect_active_notify(move |row| {
                if p.suppress_signals.get() {
                    return;
                }
                let enabled = row.is_active();
                let state = Arc::clone(&p.state);
                let cfg_path = p.config_path.clone();
                let key_path = p.key_path.clone();
                let save_lock = Arc::clone(&p.config_save_lock);
                let (tx, rx) = async_channel::bounded(1);
                p.tokio_handle.spawn(async move {
                    let res = persist_config_mutation_serialized(
                        state,
                        cfg_path,
                        key_path,
                        save_lock,
                        move |cfg| Ok(apply_about_update_patch(cfg, enabled)),
                        None,
                    )
                    .await;
                    let _ = tx.send(res).await;
                });
                let p_done = Rc::clone(&p);
                glib::MainContext::default().spawn_local(async move {
                    if let Ok(Err(err)) = rx.recv().await {
                        p_done.apply_config_to_widgets(&p_done.state.current_config());
                        p_done.toast_overlay.add_toast(adw::Toast::new(&err));
                    }
                });
            });
        }

        // Manual check update button.
        {
            let p = Rc::clone(&page);
            check_btn.connect_clicked(move |_| {
                p.trigger_check(false);
            });
        }

        // Download & verify button.
        {
            let p = Rc::clone(&page);
            download_btn.connect_clicked(move |_| {
                p.start_download();
            });
        }

        // Cancel active download.
        {
            let p = Rc::clone(&page);
            cancel_download_btn.connect_clicked(move |_| {
                if let Some(tok) = p.download_cancel.borrow().as_ref() {
                    tok.cancel();
                }
            });
        }

        // Install verified RPM via native PolicyKit pkexec dnf upgrade.
        {
            let p = Rc::clone(&page);
            install_btn.connect_clicked(move |_| {
                p.start_install();
            });
        }

        // Open downloaded updates cache directory.
        {
            let p = Rc::clone(&page);
            open_dir_btn.connect_clicked(move |_| {
                let dir = updates_cache_dir();
                let file = gio::File::for_path(&dir);
                let launcher = gtk4::FileLauncher::new(Some(&file));
                launcher.launch(Some(&p.parent_window), gio::Cancellable::NONE, |_| {});
            });
        }

        // Open GitHub release page directly.
        {
            let p = Rc::clone(&page);
            open_release_btn.connect_clicked(move |_| {
                let url = p
                    .latest_manifest
                    .borrow()
                    .as_ref()
                    .map(|m| m.html_url.clone())
                    .filter(|u| u.starts_with("https://"))
                    .unwrap_or_else(|| format!("{KOE_REPO_URL}/releases"));
                open_external_uri(&p.parent_window, &url);
            });
        }

        page
    }

    pub fn apply_config_to_widgets(&self, cfg: &Config) {
        self.suppress_signals.set(true);
        if self.auto_check_row.is_active() != cfg.app.auto_check_updates {
            self.auto_check_row.set_active(cfg.app.auto_check_updates);
        }
        self.suppress_signals.set(false);
    }

    pub fn update_doctor(&self, report: &DoctorReport) {
        *self.last_doctor.borrow_mut() = Some(report.clone());
    }

    pub fn trigger_check(self: &Rc<Self>, silent: bool) {
        if self.checking.get() || self.downloading.get() {
            return;
        }
        self.checking.set(true);
        self.check_btn.set_sensitive(false);
        self.check_btn.set_label("检查中…");
        if !silent {
            self.update_status_row
                .set_subtitle("正在通过 Cloudflare 边缘节点检测最新版本…");
        }

        let (tx, rx) = async_channel::bounded(1);
        self.tokio_handle.spawn(async move {
            let res = check_for_update().await;
            let _ = tx.send(res).await;
        });

        let p = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            p.checking.set(false);
            p.check_btn.set_sensitive(true);
            p.check_btn.set_label("检查更新");

            match rx.recv().await {
                Ok(Ok(UpdateCheckResult::UpToDate {
                    current,
                    latest,
                    source_label,
                })) => {
                    (p.on_update_badge)(false);
                    *p.latest_manifest.borrow_mut() = None;
                    *p.matching_asset.borrow_mut() = None;
                    *p.verified_rpm_path.borrow_mut() = None;
                    p.download_btn.set_visible(false);
                    p.install_btn.set_visible(false);
                    p.open_dir_btn.set_visible(false);
                    p.open_release_btn.set_visible(false);
                    p.notes_expander.set_visible(false);

                    let detail = match latest {
                        Some(ver) => {
                            format!("已是最新版本 v{current}（远端最新 v{ver} · 来源：{source_label}）")
                        }
                        None => format!("已是最新版本 v{current}（来源：{source_label}）"),
                    };
                    p.update_status_row.set_title("已是最新版本");
                    p.update_status_row.set_subtitle(&detail);
                    if !silent {
                        p.toast_overlay.add_toast(adw::Toast::new("当前已是最新版本"));
                    }
                }
                Ok(Ok(UpdateCheckResult::Available {
                    current,
                    manifest,
                    matching_asset,
                    fedora_tag,
                    arch,
                })) => {
                    (p.on_update_badge)(true);
                    let ver = manifest.version.clone();
                    let source = manifest.source_label.clone();
                    let notes = manifest.notes.trim().to_string();

                    p.update_status_row
                        .set_title(&format!("发现新版本 v{ver}"));

                    if let Some(asset) = matching_asset {
                        let size_hint = if asset.size > 0 {
                            format!("（{}）", format_bytes_human(asset.size))
                        } else {
                            String::new()
                        };
                        p.update_status_row.set_subtitle(&format!(
                            "当前 v{current} → 可更新至 v{ver}{size_hint} · 来源：{source}"
                        ));
                        p.download_btn.set_visible(true);
                        p.open_release_btn.set_visible(false);
                        *p.matching_asset.borrow_mut() = Some(asset);
                    } else {
                        let plat = fedora_tag.unwrap_or_else(|| "未知 Fedora 版本".to_string());
                        p.update_status_row.set_subtitle(&format!(
                            "当前 v{current} → v{ver}（未匹配到 {plat}.{arch} RPM，可前往发布页下载）"
                        ));
                        p.download_btn.set_visible(false);
                        p.open_release_btn.set_visible(true);
                        *p.matching_asset.borrow_mut() = None;
                    }

                    p.install_btn.set_visible(false);
                    p.open_dir_btn.set_visible(false);
                    *p.verified_rpm_path.borrow_mut() = None;
                    *p.latest_manifest.borrow_mut() = Some(*manifest);

                    if !notes.is_empty() {
                        p.notes_label.set_label(&notes);
                        p.notes_expander.set_visible(true);
                    } else {
                        p.notes_expander.set_visible(false);
                    }

                    if !silent {
                        p.toast_overlay
                            .add_toast(adw::Toast::new(&format!("发现新版本 v{ver}")));
                    }
                }
                Ok(Err(err)) => {
                    if !silent {
                        p.update_status_row.set_title("检查更新失败");
                        p.update_status_row.set_subtitle(&err);
                        p.toast_overlay
                            .add_toast(adw::Toast::new("检查更新失败，请稍后重试"));
                    }
                }
                Err(_) => {}
            }
        });
    }

    fn start_download(self: &Rc<Self>) {
        if self.downloading.get() {
            return;
        }
        let (Some(manifest), Some(asset)) = (
            self.latest_manifest.borrow().clone(),
            self.matching_asset.borrow().clone(),
        ) else {
            return;
        };

        self.downloading.set(true);
        self.check_btn.set_sensitive(false);
        self.download_btn.set_sensitive(false);
        self.install_btn.set_visible(false);
        self.open_dir_btn.set_visible(false);
        self.progress_bar.set_fraction(0.0);
        self.progress_label.set_label("正在拉取并校验 Ed25519 发布签名…");
        self.progress_box.set_visible(true);

        let cancel = CancellationToken::new();
        *self.download_cancel.borrow_mut() = Some(cancel.clone());

        let (prog_tx, prog_rx) = async_channel::unbounded::<DownloadProgress>();
        let (done_tx, done_rx) = async_channel::bounded(1);

        self.tokio_handle.spawn(async move {
            let res = download_and_verify_update(&manifest, &asset, cancel, move |prog| {
                let _ = prog_tx.try_send(prog);
            })
            .await;
            let _ = done_tx.send(res).await;
        });

        // Drive live progress UI updates.
        {
            let p = Rc::clone(self);
            glib::MainContext::default().spawn_local(async move {
                while let Ok(prog) = prog_rx.recv().await {
                    match prog.stage {
                        DownloadStage::VerifyingSignature => {
                            p.progress_label.set_label("正在校验 Ed25519 发布签名…");
                            p.progress_bar.pulse();
                        }
                        DownloadStage::Downloading => {
                            if let Some(total) = prog.total_bytes
                                && total > 0
                            {
                                let frac = (prog.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0);
                                p.progress_bar.set_fraction(frac);
                                p.progress_label.set_label(&format!(
                                    "正在下载：{} / {} ({:.0}%)",
                                    format_bytes_human(prog.downloaded_bytes),
                                    format_bytes_human(total),
                                    frac * 100.0
                                ));
                            } else {
                                p.progress_bar.pulse();
                                p.progress_label.set_label(&format!(
                                    "正在下载：{}",
                                    format_bytes_human(prog.downloaded_bytes)
                                ));
                            }
                        }
                        DownloadStage::VerifyingHash => {
                            p.progress_bar.set_fraction(1.0);
                            p.progress_label.set_label("正在核验本地 SHA-256 哈希…");
                        }
                        DownloadStage::Ready => {
                            p.progress_bar.set_fraction(1.0);
                            p.progress_label.set_label("签名与哈希双校验通过，准备就绪");
                        }
                    }
                }
            });
        }

        // Handle completion.
        {
            let p = Rc::clone(self);
            glib::MainContext::default().spawn_local(async move {
                let res = done_rx.recv().await;
                p.downloading.set(false);
                *p.download_cancel.borrow_mut() = None;
                p.check_btn.set_sensitive(true);
                p.download_btn.set_sensitive(true);

                match res {
                    Ok(Ok(verified_path)) => {
                        *p.verified_rpm_path.borrow_mut() = Some(verified_path.clone());
                        p.download_btn.set_visible(false);
                        p.install_btn.set_visible(true);
                        p.open_dir_btn.set_visible(true);
                        p.progress_box.set_visible(false);
                        p.update_status_row.set_subtitle(&format!(
                            "Ed25519 签名与 SHA-256 校验通过：{}",
                            verified_path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("已下载")
                        ));
                        p.toast_overlay
                            .add_toast(adw::Toast::new("安装包校验通过，可点击“安装更新”"));
                    }
                    Ok(Err(err)) => {
                        p.progress_box.set_visible(false);
                        p.update_status_row.set_subtitle(&err);
                        p.toast_overlay.add_toast(adw::Toast::new(&err));
                    }
                    Err(_) => {
                        p.progress_box.set_visible(false);
                    }
                }
            });
        }
    }

    fn start_install(self: &Rc<Self>) {
        let Some(rpm_path) = self.verified_rpm_path.borrow().clone() else {
            return;
        };
        self.install_btn.set_sensitive(false);
        self.install_btn.set_label("正在安装…");
        self.update_status_row
            .set_subtitle("请在系统授权弹窗中确认管理员权限以完成 RPM 升级…");

        let (tx, rx) = async_channel::bounded(1);
        self.tokio_handle.spawn(async move {
            let output = tokio::process::Command::new("pkexec")
                .arg("dnf")
                .arg("upgrade")
                .arg("-y")
                .arg(&rpm_path)
                .output()
                .await;
            let res = match output {
                Ok(out) if out.status.success() => Ok(()),
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if stderr.is_empty() {
                        Err(format!("安装未完成（退出码 {:?}）", out.status.code()))
                    } else {
                        Err(format!("安装失败：{stderr}"))
                    }
                }
                Err(err) => Err(format!("无法启动系统授权安装（pkexec）：{err}")),
            };
            let _ = tx.send(res).await;
        });

        let p = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            p.install_btn.set_sensitive(true);
            p.install_btn.set_label("安装更新");
            match rx.recv().await {
                Ok(Ok(())) => {
                    (p.on_update_badge)(false);
                    p.install_btn.set_visible(false);
                    p.update_status_row.set_title("更新安装完成");
                    p.update_status_row
                        .set_subtitle("请退出并重新启动 Koe（或注销重登以加载新版 GNOME 扩展）");
                    p.toast_overlay
                        .add_toast(adw::Toast::new("更新已安装，重启 Koe 即可使用新版本"));
                }
                Ok(Err(err)) => {
                    p.update_status_row.set_subtitle(&err);
                    p.toast_overlay.add_toast(adw::Toast::new(&err));
                }
                Err(_) => {}
            }
        });
    }
}
