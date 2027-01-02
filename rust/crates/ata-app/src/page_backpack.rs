use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use ata_core::backpack::{Backpack, Item, Kind, MAX_BYTES, MAX_ITEMS, MAX_TEXT, Source};
use gtk4::{gdk, gio, glib, prelude::*};
use libadwaita::{self as adw, prelude::*};

use crate::desk_widgets::{self as desk, Sheet};

enum Job {
    Refresh,
    Add(Vec<Source>),
    WriteNote(String),
    Remove(u64),
    Clear(Vec<Item>),
    Preview(Item),
    Export(PathBuf, Vec<Item>),
}

enum Outcome {
    List(Vec<Item>, &'static str),
    Preview(Item, Preview),
    Saved(PathBuf),
}

enum Preview {
    Image(gdk::Texture),
    Unreadable,
    Text(String),
    Binary,
}

impl Preview {
    // GdkTexture is immutable and thread-safe. Decode once on the same
    // blocking worker that reads and verifies the snapshot.
    fn prepare(kind: Kind, bytes: Vec<u8>) -> Self {
        if matches!(kind, Kind::Image | Kind::File) && previewable_png(&bytes) {
            return gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes))
                .map_or(Self::Unreadable, Self::Image);
        }
        if kind == Kind::Image {
            return Self::Unreadable;
        }
        as_text(&bytes).map_or(Self::Binary, Self::Text)
    }
}

fn work(bag: &Backpack, job: Job) -> Result<Outcome, String> {
    Ok(match job {
        Job::Refresh => Outcome::List(bag.list()?, ""),
        Job::Add(items) => Outcome::List(bag.add(items)?, "已放进背包"),
        Job::WriteNote(text) => Outcome::List(bag.add(vec![Source::Note(text)])?, "说明已放进背包"),
        Job::Remove(id) => Outcome::List(bag.remove(id)?, "已移除副本"),
        Job::Clear(confirmed) => {
            if bag.list()? != confirmed {
                return Err("背包内容已变化，请重新确认。".into());
            }
            bag.clear()?;
            Outcome::List(Vec::new(), "已清空背包")
        }
        Job::Preview(item) => {
            let data = Preview::prepare(item.kind, bag.preview(item.id)?);
            Outcome::Preview(item, data)
        }
        Job::Export(path, reviewed) => {
            bag.export(&path, &reviewed)?;
            Outcome::Saved(path)
        }
    })
}

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}

fn file_sources(files: impl IntoIterator<Item = gio::File>) -> Result<Vec<Source>, String> {
    let mut items = Vec::new();
    for file in files {
        if items.len() >= MAX_ITEMS {
            return Err("一次最多添加 32 个文件。".into());
        }
        items.push(Source::File(file.path().ok_or("请先把文件保存到本机。")?));
    }
    if items.is_empty() {
        return Err("没有选中文件。".into());
    }
    Ok(items)
}

fn file_value(value: &glib::Value) -> Result<Vec<Source>, String> {
    if let Ok(list) = value.get::<gdk::FileList>() {
        file_sources(list.files())
    } else if let Ok(file) = value.get::<gio::File>() {
        file_sources([file])
    } else {
        Err("未读取到本机文件。".into())
    }
}

const COPIED_FILES: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";
const READ_FAILED: &str = "剪贴板内容无法读取，请重新复制。";

/// A cut operation still means "take a snapshot" here. Do not move the
/// original or acknowledge the cut to the file manager.
fn uri_sources(input: &str, marked: bool) -> Result<Vec<Source>, String> {
    let mut lines = input.lines();
    let invalid = "请只复制本机文件，这一批未添加。";
    if marked && !matches!(lines.next(), Some("copy" | "cut")) {
        return Err(invalid.into());
    }
    let mut files = Vec::new();
    for line in lines.filter(|s| !(s.is_empty() || s.starts_with('#'))) {
        if files.len() == MAX_ITEMS {
            return Err("一次最多添加 32 个文件，这一批未添加。".into());
        }
        if !line.starts_with("file:") || line.contains(['\0', '#', '?']) {
            return Err(invalid.into());
        }
        let (path, host) = glib::filename_from_uri(line).map_err(|_| invalid)?;
        if !path.is_absolute()
            || host
                .as_deref()
                .is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case("localhost"))
        {
            return Err(invalid.into());
        }
        files.push(Source::File(path));
    }
    if files.is_empty() {
        return Err("没有选中文件。".into());
    }
    Ok(files)
}

async fn read_limited(stream: &gio::InputStream, limit: usize) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    loop {
        let count = (limit + 1 - data.len()).min(64 * 1024);
        let bytes = stream
            .read_bytes_future(count, glib::Priority::DEFAULT)
            .await
            .map_err(|_| READ_FAILED)?;
        if bytes.is_empty() {
            return Ok(data);
        }
        if data.len() + bytes.len() > limit {
            return Err("剪贴板内容过大。单条文字上限 2 MiB，背包总计 64 MiB。".into());
        }
        data.extend_from_slice(&bytes);
    }
}

fn protected_format(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    [
        "passwordmanagerhint",
        "sensitive",
        "secret",
        "x-keepassxc",
        "concealedtype",
    ]
    .iter()
    .any(|tag| mime.contains(tag))
}

async fn read_clipboard(
    cb: gdk::Clipboard,
    runtime: tokio::runtime::Handle,
) -> Result<Vec<Source>, String> {
    let formats = cb.formats();
    let has = |name: &str| {
        formats
            .mime_types()
            .iter()
            .any(|hint| name.eq_ignore_ascii_case(hint))
    };
    if formats.mime_types().iter().any(|m| protected_format(m)) {
        return Err("剪贴板标记为私密，未收入背包。".into());
    }
    if has(COPIED_FILES) || has(URI_LIST) {
        let (stream, mime) = cb
            .read_future(&[COPIED_FILES, URI_LIST], glib::Priority::DEFAULT)
            .await
            .map_err(|_| READ_FAILED)?;
        let bytes = read_limited(&stream, MAX_TEXT).await?;
        let input = std::str::from_utf8(&bytes).map_err(|_| READ_FAILED)?;
        return uri_sources(input, mime.eq_ignore_ascii_case(COPIED_FILES));
    }
    if formats.contains_type(gdk::FileList::static_type()) {
        let value = cb
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await
            .map_err(|_| "无法读取已复制的文件，请使用「选文件」。")?;
        return file_value(&value);
    }
    if has("image/png") {
        let (stream, _) = cb
            .read_future(&["image/png"], glib::Priority::DEFAULT)
            .await
            .map_err(|_| READ_FAILED)?;
        let bytes = read_limited(&stream, MAX_BYTES as usize).await?;
        if !previewable_png(&bytes) {
            return Err("图片过大或格式有误，可以用「选文件」添加原图。".into());
        }
        let data = runtime
            .spawn_blocking(move || {
                let original = glib::Bytes::from_owned(bytes);
                gdk::Texture::from_bytes(&original).map(|_| original.as_ref().to_vec())
            })
            .await
            .map_err(|_| READ_FAILED)?
            .map_err(|_| READ_FAILED)?;
        return Ok(vec![Source::Image(data)]);
    }
    if formats.contains_type(gdk::Texture::static_type()) {
        let image = cb
            .read_texture_future()
            .await
            .ok()
            .flatten()
            .ok_or("图片读取失败。")?;
        if i64::from(image.width()) * i64::from(image.height()) > 24_000_000 {
            return Err("图片像素过多，请用「选文件」添加原图。".into());
        }
        let data = runtime
            .spawn_blocking(move || image.save_to_png_bytes().to_vec())
            .await
            .map_err(|_| "无法保存图片。")?;
        return Ok(vec![Source::Image(data)]);
    }
    let (stream, _) = cb
        .read_future(
            &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"],
            glib::Priority::DEFAULT,
        )
        .await
        .map_err(|_| "剪贴板里没有文字、图片或文件。")?;
    let text =
        String::from_utf8(read_limited(&stream, MAX_TEXT).await?).map_err(|_| READ_FAILED)?;
    if text.contains('\0') {
        return Err(READ_FAILED.into());
    }
    Ok(vec![Source::Text(text)])
}

fn suffix(mut path: PathBuf) -> PathBuf {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
    {
        path.as_mut_os_string().push(".zip");
    }
    path
}

fn label_for(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Note => ("文字说明", "document-edit-symbolic"),
        Kind::Text => ("剪贴板文字", "edit-paste-symbolic"),
        Kind::Voice => ("语音说明", "audio-input-microphone-symbolic"),
        Kind::Image => ("剪贴板图片", "image-x-generic-symbolic"),
        Kind::File => ("文件副本", "text-x-generic-symbolic"),
        Kind::Report => ("表单报告", "view-list-symbolic"),
    }
}

/// The edit buffer belongs to the page, independent of the disk worker.
/// A failed write leaves it editable while the user makes room in the list.
struct NoteEditor {
    area: gtk4::Box,
    text: gtk4::TextView,
    add: gtk4::Button,
}

impl NoteEditor {
    fn new() -> Self {
        let area = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(9)
            .visible(false)
            .build();
        let text = gtk4::TextView::builder()
            .wrap_mode(gtk4::WrapMode::WordChar)
            .pixels_above_lines(2)
            .pixels_below_lines(2)
            .accepts_tab(false)
            .css_classes(["koe-edit"])
            .build();
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(96)
            .max_content_height(180)
            .propagate_natural_height(true)
            .child(&text)
            .build();
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 9);
        let hint = desk::line("说明尚未加入，按 Ctrl+Enter 保存。", "koe-detail");
        let cancel = gtk4::Button::with_label("取消");
        let add = gtk4::Button::builder()
            .label("放进背包")
            .css_classes(["suggested-action"])
            .sensitive(false)
            .build();
        row.append(&hint);
        row.append(&cancel);
        row.append(&add);
        area.append(&scroll);
        area.append(&row);
        let buffer = text.buffer();
        let button = add.downgrade();
        buffer.connect_changed(move |buffer| {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(buffer.char_count() > 0);
            }
        });
        let container = area.downgrade();
        cancel.connect_clicked(move |_| {
            buffer.set_text("");
            if let Some(area) = container.upgrade() {
                area.set_visible(false);
            }
        });
        let keys = gtk4::EventControllerKey::new();
        let button = add.downgrade();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && mods.contains(gdk::ModifierType::CONTROL_MASK)
                && let Some(add) = button.upgrade()
                && add.is_sensitive()
            {
                add.emit_clicked();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        text.add_controller(keys);
        Self { area, text, add }
    }

    fn finish(&self, saved: bool) {
        self.area.set_sensitive(true);
        if saved {
            self.text.buffer().set_text("");
            self.area.set_visible(false);
        } else if self.area.is_mapped() {
            self.text.grab_focus();
        }
    }
}

pub(crate) struct BackpackPage {
    note: NoteEditor,
    pub sheet: Sheet,
    toast: adw::ToastOverlay,
    runtime: tokio::runtime::Handle,
    state: Arc<ata_core::AppState>,
    last_notice: glib::WeakRef<adw::Toast>,
    jobs: async_channel::Sender<Job>,
    items: RefCell<Vec<Item>>,
    actions: gtk4::Box,
    clear: gtk4::Button,
    list: gtk4::ListBox,
    empty: gtk4::Label,
    export: gtk4::Button,
    done: adw::ActionRow,
    saved: gtk4::ListBox,
    archive: RefCell<Option<PathBuf>>,
    stats: gtk4::Label,
    meter: gtk4::ProgressBar,
    busy: gtk4::Label,
}

impl BackpackPage {
    pub fn new(
        state: Arc<ata_core::AppState>,
        toast: adw::ToastOverlay,
        runtime: tokio::runtime::Handle,
    ) -> Rc<Self> {
        let sheet = Sheet::new("voice-backpack", "猫猫背包", "cat");
        let clear = gtk4::Button::builder()
            .label("清空")
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        let busy = gtk4::Label::builder()
            .label("正在整理…")
            .css_classes(["caption"])
            .visible(false)
            .build();
        sheet.header.pack_end(&clear);
        sheet.header.pack_end(&busy);

        let actions = gtk4::Box::builder().homogeneous(true).spacing(9).build();
        let files = desk::action("list-add-symbolic", "选文件");
        let clipboard = desk::action("edit-paste-symbolic", "剪贴板");
        let note = desk::action("document-edit-symbolic", "写说明");
        files.set_tooltip_text(Some("添加本机文件，也可以拖到这里"));
        clipboard.set_tooltip_text(Some("添加刚复制的文字、图片或文件"));
        actions.append(&files);
        actions.append(&clipboard);
        actions.append(&note);
        sheet.body.append(&actions);
        let editor = NoteEditor::new();
        sheet.body.append(&editor.area);
        let done = adw::ActionRow::builder()
            .title_lines(1)
            .activatable(true)
            .subtitle("拖出 ZIP 文件，或点这里在文件夹中显示")
            .use_markup(false)
            .build();
        done.add_prefix(&gtk4::Image::from_icon_name("package-x-generic-symbolic"));
        done.add_suffix(&gtk4::Image::from_icon_name("folder-open-symbolic"));
        let saved = gtk4::ListBox::builder()
            .css_classes(["boxed-list", "koe-archive"])
            .selection_mode(gtk4::SelectionMode::None)
            .build();
        saved.append(&done);
        saved.set_visible(false);
        sheet.body.append(&saved);

        let group = adw::PreferencesGroup::builder().title("待打包").build();
        let list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let empty = desk::line(
            "把文件或文字拖到这里\n也可以先复制一张截图，再点「剪贴板」。",
            "koe-dropzone",
        );
        empty.set_justify(gtk4::Justification::Center);
        empty.set_xalign(0.5);
        group.add(&empty);
        group.add(&list);
        sheet.body.append(&group);
        sheet.body.append(&desk::line(
            "副本保存在本机，退出后仍可用。分享前请检查私密信息。",
            "dim-label",
        ));

        let foot = desk::rail();
        let stats = desk::line("", "koe-detail");
        let meter = gtk4::ProgressBar::builder().hexpand(true).build();
        let size_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        size_box.set_valign(gtk4::Align::Center);
        size_box.append(&stats);
        size_box.append(&meter);
        foot.append(&size_box);
        let export = gtk4::Button::builder()
            .label("导出 ZIP")
            .css_classes(["koe-next"])
            .valign(gtk4::Align::Center)
            .sensitive(false)
            .build();
        foot.append(&export);
        sheet.toolbar.add_bottom_bar(&foot);
        let (jobs, rx) = async_channel::bounded(16);
        let page = Rc::new(Self {
            note: editor,
            sheet,
            toast,
            runtime,
            state,
            last_notice: glib::WeakRef::new(),
            jobs,
            items: RefCell::default(),
            actions,
            clear,
            list,
            empty,
            export,
            done,
            saved,
            archive: RefCell::default(),
            stats,
            meter,
            busy,
        });
        let weak = Rc::downgrade(&page);
        page.sheet.page.connect_showing(move |_| {
            if let Some(p) = weak.upgrade() {
                p.submit(Job::Refresh);
            }
        });
        let weak = Rc::downgrade(&page);
        files.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.pick_files();
            }
        });
        let weak = Rc::downgrade(&page);
        clipboard.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.paste();
            }
        });
        let weak = Rc::downgrade(&page);
        note.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.note.area.set_visible(true);
                p.note.text.grab_focus();
            }
        });
        let weak = Rc::downgrade(&page);
        page.note.add.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.save_note();
            }
        });
        let weak = Rc::downgrade(&page);
        page.export.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.destination();
            }
        });
        let weak = Rc::downgrade(&page);
        page.clear.connect_clicked(move |_| {
            let Some(p) = weak.upgrade() else {
                return;
            };
            let approved = p.items.borrow().clone();
            glib::spawn_future_local(async move {
                if desk::confirm(
                    &p.clear,
                    "清空背包？",
                    "会移除所有暂存副本。原文件和已经导出的 ZIP 会保留。",
                    "清空",
                )
                .await
                {
                    p.submit(Job::Clear(approved));
                }
            });
        });
        page.drag_and_drop();
        let weak = Rc::downgrade(&page);
        glib::spawn_future_local(async move {
            let pack = Arc::new(Backpack::new(ata_core::state_dir().join("backpack")));
            while let Ok(job) = rx.recv().await {
                let Some(p) = weak.upgrade() else {
                    break;
                };
                p.set_busy(true);
                let writing = matches!(job, Job::WriteNote(_));
                let pack = pack.clone();
                let result = p.runtime.spawn_blocking(move || work(&pack, job)).await;
                if writing {
                    p.note.finish(matches!(result, Ok(Ok(_))));
                }
                match result {
                    Ok(Ok(Outcome::List(items, notice))) => {
                        if *p.items.borrow() != items {
                            p.archive.replace(None);
                            p.saved.set_visible(false);
                        }
                        p.items.replace(items);
                        p.render();
                        if !notice.is_empty() {
                            p.message(notice);
                        }
                    }
                    Ok(Ok(Outcome::Preview(item, data))) => {
                        if p.sheet.page.is_mapped() {
                            p.preview(&item, data)
                        }
                    }
                    Ok(Ok(Outcome::Saved(path))) => {
                        p.done.set_title(&format!(
                            "已导出  {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        p.done.set_tooltip_text(Some(&path.to_string_lossy()));
                        p.archive.replace(Some(path));
                        p.saved.set_visible(true);
                        p.message("ZIP 已保存到本机");
                    }
                    Ok(Err(e)) => p.message(&e),
                    Err(_) => p.message("本次操作未完成，请检查背包清单。"),
                }
                p.set_busy(false);
            }
        });
        page
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set_visible(busy);
        let any = !self.items.borrow().is_empty();
        self.actions.set_sensitive(!busy);
        self.clear.set_sensitive(!busy && any);
        self.export.set_sensitive(!busy && any);
        self.list.set_sensitive(!busy);
    }

    fn message(&self, text: &str) {
        // A quick series of additions should not delay an error behind
        // several identical success messages.
        if let Some(previous) = self.last_notice.upgrade() {
            previous.dismiss();
        }
        let notice = adw::Toast::new(text);
        notice.set_use_markup(false);
        notice.set_timeout(if text.chars().count() <= 12 { 2 } else { 5 });
        self.last_notice.set(Some(&notice));
        self.toast.add_toast(notice);
    }

    pub fn collect(&self, source: Source) {
        self.submit(Job::Add(vec![source]));
    }

    fn submit(&self, job: Job) {
        if self.jobs.try_send(job).is_err() {
            self.message("背包正忙，请稍后重试。");
        }
    }

    fn add_files(&self, files: Result<Vec<Source>, String>) {
        match files {
            Ok(sources) => self.submit(Job::Add(sources)),
            Err(e) => self.message(&e),
        }
    }

    fn render(self: &Rc<Self>) {
        let items = self.items.borrow();
        let n = items.len();
        let total: u64 = items.iter().map(|item| item.size).sum();
        self.sheet
            .badge
            .set_text(&format!("仅本机  ·  {n} / {MAX_ITEMS} 项"));
        self.sheet.title.set_text(if n == 0 {
            "把零散材料放在一起"
        } else {
            "确认清单，再打包"
        });
        let cfg = self.state.current_config();
        let sample = cfg
            .voice
            .commands
            .example(ata_core::voice_commands::Action::Pack);
        self.sheet.detail.set_text(&sample.map_or_else(
            || "可以添加文件、截图或说明。请在自定义口令里设置打开背包的说法。".to_owned(),
            |phrase| format!("试说「保存时报错，{phrase}」，把这句说明收进来。"),
        ));
        self.stats
            .set_text(&format!("已用 {}  /  64 MiB", size(total)));
        self.meter.set_fraction(total as f64 / MAX_BYTES as f64);
        self.empty.set_visible(n == 0);
        self.list.set_visible(n != 0);
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        for item in items.iter().rev() {
            let (caption, icon) = label_for(item.kind);
            let row = adw::ActionRow::builder()
                .title(&item.name)
                .use_markup(false)
                .subtitle(format!("{caption}  ·  {}", size(item.size)))
                .title_lines(1)
                .activatable(true)
                .tooltip_text("查看副本")
                .build();
            row.add_prefix(&gtk4::Image::from_icon_name(icon));
            let remove = desk::icon_button("user-trash-symbolic", "从背包移除");
            row.add_suffix(&remove);
            let weak = Rc::downgrade(self);
            let id = item.id;
            remove.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit(Job::Remove(id));
                }
            });
            let weak = Rc::downgrade(self);
            let shown = item.clone();
            row.connect_activated(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit(Job::Preview(shown.clone()));
                }
            });
            self.list.append(&row);
        }
    }

    fn pick_files(self: &Rc<Self>) {
        let p = self.clone();
        let chooser = gtk4::FileDialog::builder()
            .title("添加到猫猫背包")
            .accept_label("添加")
            .modal(true)
            .build();
        glib::spawn_future_local(async move {
            if let Ok(items) = chooser
                .open_multiple_future(desk::parent(&p.sheet.page).as_ref())
                .await
            {
                let mut files = Vec::new();
                for i in 0..items.n_items() {
                    let Some(file) = items.item(i).and_then(|v| v.downcast::<gio::File>().ok())
                    else {
                        p.message("有文件无法读取，未添加这一批材料。");
                        return;
                    };
                    files.push(file);
                }
                p.add_files(file_sources(files));
            }
        });
    }

    fn paste(self: &Rc<Self>) {
        let p = self.clone();
        let clipboard = self.sheet.page.clipboard();
        let changed = Rc::new(Cell::new(false));
        let flag = changed.clone();
        let id = clipboard.connect_changed(move |_| flag.set(true));
        glib::spawn_future_local(async move {
            let result = glib::future_with_timeout(
                Duration::from_secs(5),
                read_clipboard(clipboard.clone(), p.runtime.clone()),
            )
            .await;
            clipboard.disconnect(id);
            if changed.get() {
                p.message("剪贴板内容已经变了，请再点一次。");
            } else if let Ok(data) = result {
                p.add_files(data);
            } else {
                p.message("读取剪贴板超时，请重新复制。");
            }
        });
    }

    fn save_note(&self) {
        if !self.note.add.is_sensitive() {
            return;
        }
        let buffer = self.note.text.buffer();
        if buffer.char_count() as usize > MAX_TEXT {
            self.message("一条说明最多 2 MiB，请缩短后再试。");
            return;
        }
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        if self.jobs.try_send(Job::WriteNote(text.to_string())).is_ok() {
            self.note.area.set_sensitive(false);
        } else {
            self.message("背包正忙，请稍后重试。");
        }
    }

    fn preview(&self, item: &Item, preview: Preview) {
        let dialog = adw::MessageDialog::new(
            desk::parent(&self.sheet.page).as_ref(),
            Some(&item.name),
            Some(&format!(
                "{}  ·  {}",
                label_for(item.kind).0,
                size(item.size)
            )),
        );
        match preview {
            Preview::Image(texture) => {
                let picture = gtk4::Picture::for_paintable(&texture);
                picture.set_size_request(275, 190);
                picture.set_content_fit(gtk4::ContentFit::Contain);
                dialog.set_extra_child(Some(&picture));
            }
            Preview::Unreadable => dialog.set_body("图片无法预览，文件仍保留在背包里。"),
            Preview::Text(excerpt) => {
                let label = desk::line(&excerpt, "body");
                label.set_selectable(true);
                label.set_valign(gtk4::Align::Start);
                let scroll = gtk4::ScrolledWindow::builder()
                    .child(&label)
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .min_content_height(110)
                    .max_content_height(285)
                    .propagate_natural_height(true)
                    .build();
                dialog.set_extra_child(Some(&scroll));
            }
            Preview::Binary => dialog.set_body(&format!(
                "{} · 这是文件副本，导出时保留原文件内容。",
                size(item.size)
            )),
        }
        dialog.add_response("close", "关闭");
        dialog.set_close_response("close");
        dialog.present();
    }

    fn destination(self: &Rc<Self>) {
        let p = self.clone();
        let approved = self.items.borrow().clone();
        let chooser = gtk4::FileDialog::builder()
            .title("保存背包 ZIP")
            .modal(true)
            .initial_name(
                chrono::Local::now()
                    .format("Koe-%Y%m%d-%H%M%S.zip")
                    .to_string(),
            )
            .accept_label("保存")
            .build();
        glib::spawn_future_local(async move {
            if let Ok(file) = chooser
                .save_future(desk::parent(&p.sheet.page).as_ref())
                .await
            {
                if let Some(path) = file.path() {
                    p.submit(Job::Export(suffix(path), approved));
                } else {
                    p.message("请选择本机保存位置。");
                }
            }
        });
    }

    fn drag_and_drop(self: &Rc<Self>) {
        let drag = gtk4::DragSource::builder()
            .actions(gdk::DragAction::COPY)
            .build();
        let own_source = drag.downgrade();
        let drop = gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.set_types(&[
            gdk::FileList::static_type(),
            gio::File::static_type(),
            String::static_type(),
        ]);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |target, value, _, _| {
            let Some(p) = weak.upgrade() else {
                return false;
            };
            if target.current_drop().is_some_and(|drop| {
                drop.formats()
                    .mime_types()
                    .iter()
                    .any(|m| protected_format(m))
            }) {
                p.message("内容已标记为私密，未收入背包。");
                return false;
            }
            // A missed drag out of the saved row should leave this bag intact.
            if own_source.upgrade().is_some_and(|src| src.drag().is_some()) {
                return false;
            }
            if let Ok(text) = value.get::<String>() {
                p.submit(Job::Add(vec![Source::Note(text)]));
            } else {
                p.add_files(file_value(value));
            }
            true
        });
        self.sheet.body.add_controller(drop);
        let weak = Rc::downgrade(self);
        drag.connect_prepare(move |_, _, _| {
            let p = weak.upgrade()?;
            let path = p.archive.borrow().clone()?;
            let file = gio::File::for_path(&path);
            let uris = glib::Bytes::from_owned(format!("{}\r\n", file.uri()).into_bytes());
            Some(gdk::ContentProvider::new_union(&[
                gdk::ContentProvider::for_value(
                    &gdk::FileList::from_array(std::slice::from_ref(&file)).to_value(),
                ),
                gdk::ContentProvider::for_value(&file.to_value()),
                gdk::ContentProvider::for_bytes("text/uri-list", &uris),
            ]))
        });
        self.done.add_controller(drag);
        let weak = Rc::downgrade(self);
        self.done.connect_activated(move |_| {
            let Some(p) = weak.upgrade() else {
                return;
            };
            let Some(path) = p.archive.borrow().clone() else {
                return;
            };
            let loader = gtk4::FileLauncher::new(Some(&gio::File::for_path(path)));
            glib::spawn_future_local(async move {
                if loader
                    .open_containing_folder_future(desk::parent(&p.sheet.page).as_ref())
                    .await
                    .is_err()
                {
                    p.message("没有打开文件夹，可以直接拖出这条记录。");
                }
            });
        });
    }
}

fn as_text(bytes: &[u8]) -> Option<String> {
    // Cap the rendered text independently of the size of the stored file.
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains('\0') {
        return None;
    }
    let mut it = text.chars();
    let mut shown: String = it.by_ref().take(4096).collect();
    if it.next().is_some() {
        shown.push_str("\n… 仅显示开头部分");
    }
    Some(shown)
}

fn previewable_png(bytes: &[u8]) -> bool {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return false;
    }
    let dimension = |n| u32::from_be_bytes(bytes[n..n + 4].try_into().unwrap()) as u64;
    let (w, h) = (dimension(16), dimension(20));
    w > 0 && h > 0 && w * h <= 24_000_000 && w.max(h) <= 16384
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_mime_overrides_other_clipboard_contents() {
        for marker in [
            "x-kde-passwordManagerHint",
            "application/x-keepassxc",
            "org.nspasteboard.ConcealedType",
            "application/x-Secret",
            "application/x-sensitive",
            "foo/PasswordManagerHint",
            "text/plain;classification=sensitive",
        ] {
            let offers = ["text/plain", marker, "text/uri-list", "image/png"];
            assert!(offers.iter().any(|mime| protected_format(mime)), "{marker}");
        }
        for ordinary in [
            COPIED_FILES,
            URI_LIST,
            "image/png",
            "text/plain;charset=utf-8",
        ] {
            assert!(!protected_format(ordinary));
        }
    }

    #[test]
    fn copied_files_decode_local_paths_and_reject_the_whole_ambiguous_batch() {
        for (input, marked) in [
            (
                "# local\r\nfile:///tmp/a%20b.txt\r\nfile:///tmp/%E7%8C%AB\r\n",
                false,
            ),
            ("copy\nfile:///tmp/a%20b.txt\nfile:///tmp/%E7%8C%AB", true),
            (
                "cut\nfile:///tmp/a%20b.txt\nfile://localhost/tmp/%E7%8C%AB",
                true,
            ),
        ] {
            let files = uri_sources(input, marked).unwrap();
            assert!(matches!(&files[..], [Source::File(a),Source::File(b)]
                if a == std::path::Path::new("/tmp/a b.txt") && b == std::path::Path::new("/tmp/猫")));
        }
        for input in [
            "copy\n",
            "move\nfile:///tmp/a",
            "copy\nfile://remote/tmp/a",
            "copy\nfile:///tmp/a\nhttps://example.org",
            "copy\nfile:///tmp/a\0bad",
            "copy\nfile:///tmp/%00",
            "copy\nfile:///tmp/a?query",
        ] {
            assert!(uri_sources(input, true).is_err(), "{input}");
        }
        let many = "file:///tmp/a\n".repeat(33);
        assert!(uri_sources(&many, false).is_err());
    }

    #[test]
    fn bounded_clipboard_reads_preserve_whitespace_and_refuse_truncation() {
        glib::MainContext::new().block_on(async {
            let input = "  猫猫\n".repeat(8192);
            for diff in [0, 1] {
                let stream =
                    gio::MemoryInputStream::from_bytes(&glib::Bytes::from(input.as_bytes()));
                let result = read_limited(&stream.upcast(), input.len() - diff).await;
                if diff == 0 {
                    assert_eq!(result.unwrap(), input.as_bytes());
                } else {
                    assert!(result.is_err());
                }
            }
        });
    }

    #[test]
    fn zip_name_keeps_the_chosen_basename_and_existing_extensions() {
        for (input, expected) in [
            ("测试", "测试.zip"),
            ("a.v2", "a.v2.zip"),
            ("Foo.ZIP", "Foo.ZIP"),
        ] {
            assert_eq!(suffix(input.into()), PathBuf::from(expected));
        }
    }
    #[test]
    fn worker_prepares_images_and_excerpts_before_returning_to_gtk() {
        let png = include_bytes!(
            "../../../../packaging/gnome-extension/koe@silverkurali.org/companions/koe.png"
        );
        assert!(matches!(
            Preview::prepare(Kind::File, png.to_vec()),
            Preview::Image(_)
        ));
        assert!(matches!(
            Preview::prepare(Kind::Image, png[..24].to_vec()),
            Preview::Unreadable
        ));
        assert!(
            matches!(Preview::prepare(Kind::Text, b"hello".to_vec()), Preview::Text(t) if t == "hello")
        );
        assert!(matches!(
            Preview::prepare(Kind::File, vec![0, 1]),
            Preview::Binary
        ));
    }

    #[test]
    fn preview_is_utf8_safe_bounded_and_rejects_binary() {
        let huge = "鲸".repeat(9000);
        assert_eq!(
            as_text(huge.as_bytes()).unwrap().matches('鲸').count(),
            4096
        );
        assert!(as_text(b"hello\0bye").is_none());
        assert!(as_text(&[0xfa, 0x8a]).is_none());
        assert!(!previewable_png(b"bad"));
        assert!(previewable_png(include_bytes!(
            "../../../../packaging/gnome-extension/koe@silverkurali.org/companions/koe.png"
        )));
    }
}
