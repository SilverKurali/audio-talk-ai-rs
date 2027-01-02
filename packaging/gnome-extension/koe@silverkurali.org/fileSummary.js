import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import {label} from './voiceClip.js';

// Only request metadata while a file card is actually visible. Querying the
// local reference never opens its contents or follows a symlink target.
export function fileSummary(files, compact = false) {
    const style = compact ? 'koe-voice-hint' : 'koe-clip-card-text';
    const row = new St.BoxLayout({style_class: 'koe-file-summary', x_expand: true});
    const count = files.paths.length;
    const icon = new St.Icon({
        icon_name: count > 1 ? 'folder-symbolic' : 'text-x-generic-symbolic',
        icon_size: compact ? 18 : 26,
        y_align: Clutter.ActorAlign.CENTER,
    });
    const lines = new St.BoxLayout({
        orientation: Clutter.Orientation.VERTICAL,
        x_expand: true, y_align: Clutter.ActorAlign.CENTER,
    });
    const line = (value, cls) => {
        const text = new St.Label({text: value, style_class: cls, x_expand: true});
        text.clutter_text.ellipsize = Pango.EllipsizeMode.MIDDLE;
        lines.add_child(text);
        return text;
    };
    row.add_child(icon);
    row.add_child(lines);
    const name = label(files.names[0], 55);
    const caption = line(count > 1 ? count + ' 个文件' : name, style);
    if (count > 1) {
        if (compact)
            caption.text += '  ·  ' + label(files.names.join('、'), 55);
        else {
            for (const entry of files.names.slice(0, 3))
                line(label(entry, 42), 'koe-file-detail');
            if (count > 3)
                line('另有 ' + (count - 3) + ' 个文件', 'koe-file-detail');
        }
    } else {
        const directory = label(GLib.path_get_dirname(files.paths[0]), 40);
        const details = compact ? null : line(directory, 'koe-file-detail');
        const cancel = new Gio.Cancellable();
        row.connect('destroy', () => cancel.cancel());
        const file = Gio.File.new_for_path(files.paths[0]);
        file.query_info_async('standard::type,standard::size,standard::symbolic-icon',
            Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS, GLib.PRIORITY_LOW, cancel, (f, res) => {
                try {
                    const info = f.query_info_finish(res);
                    if (cancel.is_cancelled())
                        return;
                    const themed = info.get_symbolic_icon();
                    if (themed instanceof Gio.ThemedIcon)
                        icon.set_gicon(themed);
                    const text = info.get_file_type() === Gio.FileType.DIRECTORY
                        ? '文件夹' : GLib.format_size(info.get_size());
                    if (details)
                        details.text = text + '  ·  ' + directory;
                    else
                        caption.text = name + '  ·  ' + text;
                } catch {
                    // Missing or inaccessible files still have a valid copied name.
                }
            });
    }
    return row;
}
