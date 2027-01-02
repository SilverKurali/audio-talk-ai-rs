// Separate Wayland client. Do not import GTK in the Shell process.
// All note data comes from stdin and disappears with this window.
import Gdk from 'gi://Gdk?version=4.0';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Gtk from 'gi://Gtk?version=4.0';
import Pango from 'gi://Pango';

import {label, safeText} from './voiceClip.js';
import {companionFor} from './voiceCompanions.js';

GLib.set_prgname('koe-note');
GLib.set_application_name('Koe');
Gtk.init();
const loop = new GLib.MainLoop(null, false);
const input = new Gio.DataInputStream({base_stream: new GioUnix.InputStream({fd: 0})});
const css = new Gtk.CssProvider();
const avatarCss = new Gtk.CssProvider();
const display = Gdk.Display.get_default();
const directory = Gio.File.new_for_uri(import.meta.url).get_parent().get_child('companions');
css.load_from_string(`
    window {background-color: transparent;}
    .note {border-radius: 19px; border: 1px solid #c4dfd9; color: #17393b;
        background: linear-gradient(125deg, #e2f8f0, #f8f9f1 85%); padding: 10px 12px 12px;}
    button {color: #244c4c; box-shadow: none; background: transparent; border: none;
        font-size: 10pt; font-weight: 600; min-height: 28px; min-width: 24px; padding: 1px 7px; border-radius: 10px;}
    button:hover {background-color: #c9e8df;}
    .use {background: #10665f; color: white; padding: 3px 13px;}
    .use:hover {background: #09564e;}
    .title {font-weight: 750; font-size: 11pt;}
    .avatar {padding: 0;}
    .body {background-color: rgba(255,255,255,.82); padding: 10px;
        border-radius: 11px; border: 1px solid #d5e8e2; color: #152d32;}
    .body:hover {border-color: #55ae9b; background-color: white;}
    .body label {font-size: 11.5pt;}
    .body image, .hint {color: #426967;}
    .hint {font-size: 9.5pt;}
`);
for (const provider of [css, avatarCss])
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION);

let current;
const send = action => {
    if (current)
        print(JSON.stringify({action, revision: current.revision}));
};
const win = new Gtk.Window({title: 'Koe · 灵感纸条', default_width: 332, decorated: false,
    resizable: false, focusable: false});
win.connect('close-request', () => { send('remove'); return true; });
const card = new Gtk.Box({orientation: Gtk.Orientation.VERTICAL, spacing: 9, css_classes: ['note']});
win.child = card;
function button(parent, action, options) {
    const widget = new Gtk.Button({focus_on_click: false, ...options});
    widget.connect('clicked', () => send(action));
    parent.append(widget);
    return widget;
}
const header = new Gtk.Box({spacing: 5});
card.append(header);
const portrait = new Gtk.Box({width_request: 38, height_request: 38});
button(header, 'pet', {child: portrait, css_classes: ['avatar'], tooltip_text: '和搭档打招呼'});
const handle = new Gtk.WindowHandle({hexpand: true, child: new Gtk.Label({
    label: '灵感纸条', xalign: 0, css_classes: ['title']})});
handle.set_cursor_from_name('move');
header.append(handle);
const cycle = button(header, 'cycle', {tooltip_text: '切换到上一张纸条'});
button(header, 'remove', {icon_name: 'window-close-symbolic', tooltip_text: '删除这张纸条'});

const body = new Gtk.Box({spacing: 8, css_classes: ['body'], tooltip_text: '拖动正文，放到支持文本拖放的应用'});
const text = new Gtk.Label({xalign: 0, hexpand: true, wrap: true, wrap_mode: Pango.WrapMode.WORD_CHAR,
    ellipsize: Pango.EllipsizeMode.END, lines: 4, max_width_chars: 22});
body.append(text);
body.append(new Gtk.Image({icon_name: 'list-drag-handle-symbolic'}));
body.set_cursor_from_name('grab');
card.append(body);

const footer = new Gtk.Box({spacing: 6});
card.append(footer);
const merge = button(footer, 'join', {label: '合并上一张'});
const hint = new Gtk.Label({label: '拖动正文到输入框', xalign: 0, css_classes: ['hint']});
footer.append(hint);
footer.append(new Gtk.Box({hexpand: true}));
button(footer, 'use', {label: '使用纸条', css_classes: ['use']});

const source = new Gtk.DragSource({actions: Gdk.DragAction.COPY});
source.connect('prepare', () => {
    const value = new GObject.Value();
    value.init(GObject.TYPE_STRING);
    value.set_string(current.text);
    return Gdk.ContentProvider.new_for_value(value);
});
source.connect('drag-begin', () => {
    source.set_icon(Gtk.WidgetPaintable.new(body), 24, 18);
    body.set_cursor_from_name('grabbing');
});
source.connect('drag-end', () => {
    body.set_cursor_from_name('grab');
    send('dropped');
});
body.add_controller(source);

function show(note) {
    if (!safeText(note.text) || note.text.length > 8192 || Array.from(note.text).length > 4096)
        throw new Error('Invalid note');
    if (source.get_drag())
        source.drag_cancel();
    current = note;
    const id = companionFor(note.companion).id;
    const cat = id === 'cat';
    const file = directory.get_child(cat ? 'koe.png' : id + '.png');
    avatarCss.load_from_string(`.avatar box {
        background-image: url("${file.get_uri()}");
        background-repeat: no-repeat; background-size: ${cat ? 36 : 114}px;
        background-position: left top;}`);
    cycle.visible = merge.visible = note.count > 1;
    hint.visible = !merge.visible;
    cycle.label = '‹  ' + (note.index + 1) + ' / ' + note.count;
    text.label = note.text.length <= 110 ? note.text : label(note.text, 110);
    win.visible = true;
    send('shown');
}

function read() {
    input.read_line_async(GLib.PRIORITY_DEFAULT, null, (stream, result) => {
        try {
            const [line] = stream.read_line_finish_utf8(result);
            if (!line)
                return loop.quit();
            show(JSON.parse(line));
            read();
        } catch {
            loop.quit();
        }
    });
}
read();
loop.run();
win.destroy();
