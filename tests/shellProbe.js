// Loaded only in the private compositor created by tests/gnome-shell.sh.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const output = name => GLib.file_set_contents(GLib.get_home_dir() + '/' + name, 'ok');
const recording = {
    state: 'recording', detail: '', partialText: 'example', hotkey: 'F9',
    voiceEnabled: true, autoSubmit: false, autostart: false,
    capsuleEnabled: true, capsulePosition: 'bottom-center',
};

export default class Probe extends Extension {
    enable() {
        const prefs = new Gio.Settings({schema_id: 'org.gnome.desktop.a11y.interface'});
        let phase = 0;
        this._poll = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
            Main.overview.hide();
            const koe = Main.extensionManager.lookup('koe@silverkurali.org')?.stateObj;
            if (!koe?._enabled || Main.overview.visible)
                return GLib.SOURCE_CONTINUE;
            const buddy = koe._buddy;
            const capsule = koe._capsule;
            switch (phase) {
            case 0:
                koe._applySnapshot(recording);
                if (!buddy._tick || !capsule._pulseSourceId || capsule._container.reactive)
                    return GLib.SOURCE_CONTINUE;
                prefs.set_string('reduced-motion', 'reduce');
                break;
            case 1:
                if (buddy._tick || capsule._pulseSourceId || !capsule._recording)
                    return GLib.SOURCE_CONTINUE;
                prefs.set_string('reduced-motion', 'no-preference');
                break;
            case 2:
                if (!buddy._tick || !capsule._pulseSourceId)
                    return GLib.SOURCE_CONTINUE;
                koe._applySnapshot({...recording, state: 'idle'});
                break;
            case 3:
                if (capsule._container.visible || capsule._partialLabel.text || capsule._stateLabel.text)
                    return GLib.SOURCE_CONTINUE;
                koe._applySnapshot({...recording, detail: '已纠正 · example'});
                if (!buddy._tick || !capsule._pulseSourceId || !capsule._rewindSourceId)
                    throw new Error('Missing Koe recording timers');
                this._shutdown = global.connect('shutdown', () => {
                    // Retain both objects. Dropping the extension's pointers
                    // alone would let timers draw on disposed actors.
                    if (!buddy._tick && !capsule._pulseSourceId && !capsule._rewindSourceId &&
                        !koe._watchId && !koe._stopWatchingMotion && !koe._enabled)
                        output('stopped');
                });
                output('recording');
                this._poll = 0;
                return GLib.SOURCE_REMOVE;
            }
            phase++;
            return GLib.SOURCE_CONTINUE;
        });
    }

    disable() {
        if (this._poll)
            GLib.Source.remove(this._poll);
        if (this._shutdown)
            global.disconnect(this._shutdown);
    }
}
