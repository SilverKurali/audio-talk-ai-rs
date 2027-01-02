// A GTK drag source needs its own Wayland surface and the real button serial.
// Send just the visible note over private pipes. No synthetic keys or clipboard.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const script = Gio.File.new_for_uri(import.meta.url).get_parent().get_child('noteWindow.js');

export class NativeNote {
    constructor(event, fallback) {
        this._event = event;
        this._fallback = fallback;
        this._revision = 0;
        this._watch = [];
        this._cancel = new Gio.Cancellable();
    }

    _listen(obj, name, fn) {
        this._watch.push([obj, obj.connect(name, fn)]);
    }

    start() {
        const launcher = new Gio.SubprocessLauncher({
            flags: Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE,
        });
        launcher.setenv('GDK_BACKEND', 'wayland', true);
        launcher.unsetenv('XDG_ACTIVATION_TOKEN');
        launcher.unsetenv('DESKTOP_STARTUP_ID');
        const argv = ['/usr/bin/gjs', '-m', script.get_path()];
        this._client = Meta.WaylandClient.new_subprocess(global.context, launcher, argv);
        this._sub = this._client.get_subprocess();
        this._output = this._sub.get_stdin_pipe();
        this._input = new Gio.DataInputStream({base_stream: this._sub.get_stdout_pipe()});
        this._listen(global.display, 'window-created', (_display, win) => {
            if (this._window || !this._client.owns_window(win))
                return;
            this._window = win;
            win.hide_from_window_list();
            win.set_type(Meta.WindowType.UTILITY);
        });
        this._listen(global.window_manager, 'map', (_wm, actor) => {
            if (this._window && actor.meta_window === this._window && !this._mapped) {
                this._mapped = true;
                this._window.make_above();
                this._window.stick();
                this._place();
                this._queueRestore();
                this._listen(this._window, 'position-changed', () => this._moved());
                this._listen(this._window, 'size-changed', () => this._moved());
                this._event('ready', this._window.get_frame_rect());
            }
        });
        // Moving the window via Gtk.WindowHandle can focus the utility after a drag.
        this._listen(global.display, 'grab-op-end', (_display, win) => {
            if (this._window && win === this._window)
                this._queueRestore();
        });
        this._listen(Main.layoutManager, 'monitors-changed', () => this._place());
        this._focus = global.display.focus_window;
        this._listen(global.display, 'notify::focus-window', () => {
            const win = global.display.focus_window;
            if (win && win !== this._window && !this._client.owns_window(win))
                this._focus = win;
        });
        this._startTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 3200, () => {
            this._startTimer = 0;
            if (!this._mapped)
                this._failed();
            return GLib.SOURCE_REMOVE;
        });
        this._sub.wait_async(this._cancel, (proc, res) => {
            try { proc.wait_finish(res); } catch { /* the deck was cleared */ }
            this._failed();
        });
        this._receive();
    }

    _moved() {
        this._event('moved', this._window.get_frame_rect());
    }

    _place() {
        if (!this._mapped)
            return;
        const area = Main.layoutManager.getWorkAreaForMonitor(Main.layoutManager.primaryIndex);
        const {width} = this._window.get_frame_rect();
        this._window.move_frame(false, Math.max(area.x, area.x + area.width - width - 24), area.y + 24);
    }

    _queueRestore() {
        if (this._focusIdle)
            return;
        this._focusIdle = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._focusIdle = 0;
            this.restoreFocus();
            return GLib.SOURCE_REMOVE;
        });
    }

    restoreFocus() {
        if (this._window && global.display.focus_window === this._window &&
            this._focus?.get_compositor_private() && this._focus.showing_on_its_workspace())
            this._focus.activate(global.get_current_time());
    }

    update(deck, companion, animate) {
        this._next = JSON.stringify({revision: ++this._revision, text: deck.current,
            count: deck.count, index: deck.index, companion}) + '\n';
        this._animate = animate;
        this._flush();
    }

    _flush() {
        if (!this._next || this._writing || this._cancel.is_cancelled())
            return;
        this._writing = true;
        const bytes = new TextEncoder().encode(this._next);
        this._next = null;
        this._output.write_all_async(bytes, GLib.PRIORITY_DEFAULT, this._cancel, (stream, res) => {
            try {
                stream.write_all_finish(res);
            } catch {
                this._failed();
                return;
            }
            this._writing = false;
            this._flush();
        });
    }

    _receive() {
        this._input.read_line_async(GLib.PRIORITY_DEFAULT, this._cancel, (stream, res) => {
            if (this._cancel.is_cancelled())
                return;
            try {
                const [line] = stream.read_line_finish_utf8(res);
                if (!line)
                    return this._failed();
                const {revision, action} = JSON.parse(line);
                if (revision === this._revision && this._window) {
                    if (action !== 'shown')
                        this.restoreFocus();
                    if (action !== 'shown' || this._mapped && this._animate)
                        this._event(action, this._window.get_frame_rect());
                }
            } catch {
                this._failed();
                return;
            }
            if (!this._cancel.is_cancelled())
                this._receive();
        });
    }

    _failed() {
        if (this._cancel.is_cancelled())
            return;
        this.close();
        this._fallback();
    }

    close() {
        this._cancel.cancel();
        if (this._focusIdle)
            GLib.Source.remove(this._focusIdle);
        this._focusIdle = 0;
        if (this._startTimer)
            GLib.Source.remove(this._startTimer);
        this._startTimer = 0;
        for (const [obj, id] of this._watch)
            obj.disconnect(id);
        this._watch = [];
        this._next = this._window = this._focus = null;
        this._sub?.force_exit();
        this._client = this._sub = this._input = this._output = null;
    }
}
