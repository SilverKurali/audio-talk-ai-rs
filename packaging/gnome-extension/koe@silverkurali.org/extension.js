import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {ClipboardBridge} from './clipboardBridge.js';
import {correctionLabel, recordingLabel} from './voiceReactions.js';
import {VoiceBuddy} from './voiceBuddy.js';
import {CompanionPicker, motionReduced, watchMotion} from './voiceDelivery.js';

const BUS_NAME = 'org.silverkurali.Koe.Shell';
const OBJECT_PATH = '/org/silverkurali/Koe/Shell';
const INTERFACE_NAME = 'org.silverkurali.Koe.Shell';

const CLIPBOARD_BUS_NAME = 'org.silverkurali.Koe.ClipboardBridge';
const CLIPBOARD_OBJECT_PATH = '/org/silverkurali/Koe/ClipboardBridge';
const CLIPBOARD_INTERFACE_NAME = 'org.silverkurali.Koe.ClipboardBridge';
const CLIPBOARD_POPUP_WM_CLASS = 'org.silverkurali.Koe';
const CLIPBOARD_POPUP_TITLE = 'KOE-CopyLite';

const CAPSULE_BOTTOM_MARGIN = 56;
const CAPSULE_TOP_MARGIN = 48;
const CAPSULE_ANIM_MS = 180;
const PULSE_INTERVAL_MS = 390;
const DBUS_TIMEOUT_MS = 5000;

/**
 * Unpack a D-Bus snapshot tuple (ssssbbbbs) or wrapped struct ((ssssbbbbs)).
 *
 * @param {GLib.Variant|Array<unknown>|null} raw
 * @returns {object|null}
 */
function unpackSnapshot(raw) {
    let values = raw;
    if (values && typeof values.deepUnpack === 'function')
        values = values.deepUnpack();

    if (Array.isArray(values) && values.length === 1 && Array.isArray(values[0]))
        values = values[0];

    if (!Array.isArray(values) || values.length < 9)
        return null;

    return {
        state: String(values[0] ?? 'idle'),
        detail: String(values[1] ?? ''),
        partialText: String(values[2] ?? ''),
        hotkey: String(values[3] ?? ''),
        voiceEnabled: Boolean(values[4]),
        autoSubmit: Boolean(values[5]),
        autostart: Boolean(values[6]),
        capsuleEnabled: Boolean(values[7]),
        capsulePosition: String(values[8] ?? 'bottom-center'),
    };
}

/**
 * Non-focus-stealing GNOME Shell OSD recording capsule mounted on uiGroup.
 */
class KoeCapsule {
    constructor(buddy) {
        this._buddy = buddy;
        this._visible = false;
        this._recording = false;
        this._position = 'bottom-center';
        this._pulseSourceId = 0;
        this._pulseDimmed = false;
        this._rewindSourceId = 0;
        this._rewindDetail = '';

        this._container = new St.BoxLayout({
            style_class: 'osd-window koe-capsule',
            reactive: false,
            can_focus: false,
            visible: false,
            opacity: 0,
        });

        // A recording indicator, never a simulated microphone level.
        this._wave = new St.BoxLayout({
            style_class: 'koe-wave',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._bars = [6, 13, 20, 13, 6].map(height => {
            const bar = new St.Widget({style_class: 'koe-bar', style: `height: ${height}px;`,
                y_align: Clutter.ActorAlign.CENTER, reactive: false});
            bar.set_pivot_point(.5, .5);
            this._wave.add_child(bar);
            return bar;
        });

        this._stateLabel = new St.Label({
            style_class: 'koe-state-label',
            y_align: Clutter.ActorAlign.CENTER,
            text: '',
        });

        this._separator = new St.Widget({
            style_class: 'koe-separator',
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });

        this._partialLabel = new St.Label({
            style_class: 'koe-partial',
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
            text: '',
        });
        this._partialLabel.clutter_text.ellipsize = Pango.EllipsizeMode.START;
        this._partialLabel.clutter_text.single_line_mode = true;
        this._partialLabel.clutter_text.line_wrap = false;

        this._container.add_child(this._wave);
        this._container.add_child(this._stateLabel);
        this._container.add_child(this._separator);
        this._container.add_child(this._partialLabel);

        Main.layoutManager.uiGroup.add_child(this._container);

        this._monitorsChangedId = Main.layoutManager.connect('monitors-changed', () => {
            if (this._visible)
                this._reposition();
        });
    }

    update(snapshot) {
        if (!snapshot || !snapshot.capsuleEnabled ||
            snapshot.state === 'idle' || snapshot.state === 'doctor_error') {
            this.hide();
            return;
        }

        let waveClass = 'koe-wave';
        let primaryText = '';
        let secondaryText = '';

        switch (snapshot.state) {
        case 'recording':
            waveClass = 'koe-wave koe-wave-recording';
            primaryText = recordingLabel(snapshot);
            secondaryText = snapshot.partialText.trim();
            break;
        case 'connecting':
            waveClass = 'koe-wave koe-wave-busy';
            primaryText = '正在连接…';
            secondaryText = snapshot.partialText.trim();
            break;
        case 'stopping_delayed':
        case 'stopping':
            waveClass = 'koe-wave koe-wave-busy';
            primaryText = '正在识别…';
            secondaryText = snapshot.partialText.trim();
            break;
        case 'error':
            waveClass = 'koe-wave koe-wave-error';
            primaryText = '识别出错';
            secondaryText = snapshot.detail.trim();
            break;
        default:
            this.hide();
            return;
        }

        this._position = snapshot.capsulePosition === 'top-center'
            ? 'top-center'
            : 'bottom-center';

        this._wave.style_class = waveClass;
        const correction = correctionLabel(snapshot);
        this._showCorrection(correction, primaryText);
        this._stateLabel.text = this._rewindSourceId ? correction : primaryText;
        this._partialLabel.clutter_text.ellipsize = snapshot.state === 'error'
            ? Pango.EllipsizeMode.END
            : Pango.EllipsizeMode.START;

        if (secondaryText.length > 0) {
            this._separator.show();
            this._partialLabel.text = secondaryText;
            this._partialLabel.show();
        } else {
            this._separator.hide();
            this._partialLabel.text = '';
            this._partialLabel.hide();
        }

        this._recording = snapshot.state === 'recording';
        this.syncPulse();
        this._showAndPosition();
        this._buddy.voice(snapshot, !!this._rewindSourceId);
    }

    // Repeated streaming updates may include the same correction. Show it
    // once, without hiding the recording indicator or holding back the new text.
    _showCorrection(detail, primaryText) {
        if (this._rewindDetail === detail)
            return;
        this._rewindDetail = detail;
        if (this._rewindSourceId)
            GLib.Source.remove(this._rewindSourceId);
        this._rewindSourceId = 0;
        this._partialLabel.remove_all_transitions();
        this._partialLabel.opacity = 255;
        this._partialLabel.translation_x = 0;
        this._stateLabel.remove_style_class_name('koe-rewound');
        if (!detail)
            return;

        this._stateLabel.add_style_class_name('koe-rewound');
        if (!motionReduced()) {
            this._partialLabel.translation_x = 12;
            this._partialLabel.opacity = 80;
            this._partialLabel.ease({
                translation_x: 0, opacity: 255, duration: 210,
                mode: Clutter.AnimationMode.EASE_OUT_CUBIC,
            });
        }
        this._rewindSourceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 1350, () => {
            this._rewindSourceId = 0;
            this._stateLabel.remove_style_class_name('koe-rewound');
            this._stateLabel.text = primaryText;
            this._buddy.finishRewind();
            this._reposition();
            return GLib.SOURCE_REMOVE;
        });
    }

    _showAndPosition() {
        if (!this._container)
            return;

        const appearing = !this._visible;
        // Mark the new caption live before cancelling a pending fade-out.
        this._visible = true;
        this._container.remove_all_transitions();

        const animate = !motionReduced();
        if (appearing) {
            this._container.opacity = animate ? 0 : 255;
            this._container.show();
            this._container.ensure_style();
            this._reposition();

            if (animate) {
                this._container.translation_y = this._position === 'top-center' ? -8 : 8;
                this._container.ease({
                    opacity: 255,
                    translation_y: 0,
                    duration: CAPSULE_ANIM_MS,
                    mode: Clutter.AnimationMode.EASE_OUT_QUAD,
                });
            } else {
                this._container.translation_y = 0;
                this._container.opacity = 255;
            }
        } else {
            this._container.opacity = 255;
            this._container.translation_y = 0;
            this._reposition();
        }
    }

    _reposition() {
        const monitor = Main.layoutManager.primaryMonitor;
        if (!monitor || !this._container)
            return;

        const maxAllowedWidth = Math.max(160, Math.min(640, monitor.width - 48));
        this._container.set_style(`max-width: ${maxAllowedWidth}px;`);

        const [, natWidth] = this._container.get_preferred_width(-1);
        const width = Math.min(natWidth, maxAllowedWidth);
        const [, natHeight] = this._container.get_preferred_height(width);
        const height = Math.max(natHeight, 1);

        const x = Math.round(monitor.x + (monitor.width - width) / 2);
        let y;
        if (this._position === 'top-center') {
            const topBarHeight = Main.panel ? Main.panel.height : 0;
            y = monitor.y + topBarHeight + CAPSULE_TOP_MARGIN;
        } else {
            y = monitor.y + monitor.height - height - CAPSULE_BOTTOM_MARGIN;
        }

        this._container.set_position(x, Math.round(y));
    }

    syncPulse() {
        const pulse = this._recording && !motionReduced();
        if (pulse === !!this._pulseSourceId)
            return;
        if (!pulse)
            return this._stopPulse();
        this._pulseSourceId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PULSE_INTERVAL_MS, () => {
            this._pulseDimmed = !this._pulseDimmed;
            this._bars.forEach((bar, i) => bar.ease({
                scale_y: (i % 2 === 0) === this._pulseDimmed ? .55 : 1,
                duration: 340,
                mode: Clutter.AnimationMode.EASE_IN_OUT_SINE,
            }));
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopPulse() {
        if (this._pulseSourceId !== 0) {
            GLib.Source.remove(this._pulseSourceId);
            this._pulseSourceId = 0;
        }
        this._pulseDimmed = false;
        for (const bar of this._bars) {
            bar.remove_all_transitions();
            bar.scale_y = 1;
        }
    }

    hide() {
        this._buddy.voice(null, false);
        this._showCorrection('');
        this._recording = false;
        this._stopPulse();
        if (!this._visible)
            return;

        this._visible = false;
        if (!this._container)
            return;

        const finish = () => {
            if (this._visible || !this._container)
                return;
            this._container.hide();
            this._container.translation_y = 0;
            // The capsule outlives the recording. Drop the last transcript,
            // correction or error as soon as it is no longer on screen.
            this._stateLabel.text = '';
            this._partialLabel.text = '';
            this._partialLabel.hide();
            this._separator.hide();
        };
        this._container.remove_all_transitions();
        if (!motionReduced()) {
            this._container.ease({
                opacity: 0,
                translation_y: this._position === 'top-center' ? -6 : 6,
                duration: CAPSULE_ANIM_MS,
                mode: Clutter.AnimationMode.EASE_IN_QUAD,
                onComplete: finish,
            });
        } else {
            this._container.opacity = 0;
            finish();
        }
    }

    destroy() {
        this._showCorrection('');
        this._visible = false;
        this._stopPulse();

        if (this._monitorsChangedId !== 0) {
            Main.layoutManager.disconnect(this._monitorsChangedId);
            this._monitorsChangedId = 0;
        }

        if (this._container) {
            this._container.remove_all_transitions();
            const parent = this._container.get_parent();
            if (parent)
                parent.remove_child(this._container);
            this._container.destroy();
            this._container = null;
        }

        this._bars = [];
        this._wave = null;
        this._stateLabel = null;
        this._separator = null;
        this._partialLabel = null;
    }
}

/**
 * Native GNOME top bar indicator with quick-toggle popup menu.
 */
class KoeIndicator {
    constructor(uuid, actions) {
        this._actions = actions;
        this._connected = false;
        this._syncingMenu = false;

        this._button = new PanelMenu.Button(0.0, 'Koe Voice Input', false);

        const panelBox = new St.BoxLayout({
            style_class: 'panel-status-menu-box koe-panel-box',
        });

        // St can load application icons as full-colour even for symbolic themes.
        // Paint the same five strokes in the panel's actual foreground colour.
        this._icon = new St.DrawingArea({
            style_class: 'koe-panel-icon', y_align: Clutter.ActorAlign.CENTER,
        });
        this._icon.connect('repaint', area => {
            const cr = area.get_context();
            try {
                const [w, h] = area.get_surface_size();
                const color = area.get_theme_node().get_foreground_color();
                cr.scale(w / 16, h / 16);
                cr.setSourceRGBA(color.red / 255, color.green / 255, color.blue / 255, color.alpha / 255);
                cr.setLineWidth(2.15);
                cr.setLineCap(1);
                [1, 3.4, 6.2, 3.4, 1].forEach((r, i) => {
                    cr.moveTo(1.6 + 3.2 * i, 8 - r);
                    cr.lineTo(1.6 + 3.2 * i, 8 + r);
                });
                cr.stroke();
            } finally {
                cr.$dispose();
            }
        });

        this._dot = new St.Widget({
            style_class: 'koe-panel-dot koe-panel-dot-offline',
            y_align: Clutter.ActorAlign.CENTER,
        });

        panelBox.add_child(this._icon);
        panelBox.add_child(this._dot);
        this._button.add_child(panelBox);

        this._openItem = new PopupMenu.PopupMenuItem('打开 Koe');
        this._openItem.connect('activate', () => {
            this._actions.onOpenOrToggle();
        });
        this._button.menu.addMenuItem(this._openItem);

        this._clipboardItem = new PopupMenu.PopupMenuItem('历史剪贴板');
        this._clipboardItem.connect('activate', () => {
            this._actions.onOpenClipboard();
        });
        this._button.menu.addMenuItem(this._clipboardItem);
        this._button.menu.addMenuItem(actions.picker.item);

        this._statusItem = new PopupMenu.PopupMenuItem('状态：Koe 未运行', {
            reactive: false,
            can_focus: false,
        });
        this._statusItem.label.add_style_class_name('koe-status-label');
        this._button.menu.addMenuItem(this._statusItem);

        this._button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        this._voiceSwitch = new PopupMenu.PopupSwitchMenuItem('启用语音输入', false);
        this._voiceSwitch.connect('toggled', (_item, state) => {
            if (!this._syncingMenu && this._connected)
                this._actions.onSetVoiceEnabled(state);
        });
        this._button.menu.addMenuItem(this._voiceSwitch);

        this._autoSubmitSwitch = new PopupMenu.PopupSwitchMenuItem('自动上屏', false);
        this._autoSubmitSwitch.connect('toggled', (_item, state) => {
            if (!this._syncingMenu && this._connected)
                this._actions.onSetAutoSubmit(state);
        });
        this._button.menu.addMenuItem(this._autoSubmitSwitch);

        this._autostartSwitch = new PopupMenu.PopupSwitchMenuItem('开机静默启动', false);
        this._autostartSwitch.connect('toggled', (_item, state) => {
            if (!this._syncingMenu && this._connected)
                this._actions.onSetAutostart(state);
        });
        this._button.menu.addMenuItem(this._autostartSwitch);

        this._button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        this._diagItem = new PopupMenu.PopupMenuItem('环境诊断');
        this._diagItem.connect('activate', () => {
            if (this._connected)
                this._actions.onShowDiagnostics();
        });
        this._button.menu.addMenuItem(this._diagItem);

        this._quitItem = new PopupMenu.PopupMenuItem('退出 Koe');
        this._quitItem.connect('activate', () => {
            if (this._connected)
                this._actions.onQuit();
        });
        this._button.menu.addMenuItem(this._quitItem);

        Main.panel.addToStatusArea(uuid, this._button);
        this.setOffline();
    }

    setOffline() {
        this._connected = false;
        this._syncingMenu = true;

        this._statusItem.label.text = '状态：Koe 未运行';
        this._dot.style_class = 'koe-panel-dot koe-panel-dot-offline';
        this._icon.opacity = 150;

        this._voiceSwitch.setToggleState(false);
        this._autoSubmitSwitch.setToggleState(false);
        this._autostartSwitch.setToggleState(false);

        this._voiceSwitch.setSensitive(false);
        this._autoSubmitSwitch.setSensitive(false);
        this._autostartSwitch.setSensitive(false);
        this._diagItem.setSensitive(false);
        this._quitItem.setSensitive(false);

        this._syncingMenu = false;
    }

    updateSnapshot(snapshot) {
        this._connected = true;
        this._syncingMenu = true;

        this._voiceSwitch.setSensitive(true);
        this._autoSubmitSwitch.setSensitive(true);
        this._autostartSwitch.setSensitive(true);
        this._diagItem.setSensitive(true);
        this._quitItem.setSensitive(true);

        this._voiceSwitch.setToggleState(snapshot.voiceEnabled);
        this._autoSubmitSwitch.setToggleState(snapshot.autoSubmit);
        this._autostartSwitch.setToggleState(snapshot.autostart);

        let statusText;
        let dotClass;
        let iconOpacity = 255;

        switch (snapshot.state) {
        case 'doctor_error':
            statusText = '状态：需要环境诊断';
            dotClass = 'koe-panel-dot koe-panel-dot-error';
            break;
        case 'error':
            statusText = '状态：识别出错';
            dotClass = 'koe-panel-dot koe-panel-dot-error';
            break;
        case 'recording':
            statusText = '状态：录音中';
            dotClass = 'koe-panel-dot koe-panel-dot-recording';
            break;
        case 'connecting':
            statusText = '状态：正在连接…';
            dotClass = 'koe-panel-dot koe-panel-dot-busy';
            break;
        case 'stopping_delayed':
        case 'stopping':
            statusText = '状态：正在识别…';
            dotClass = 'koe-panel-dot koe-panel-dot-busy';
            break;
        case 'idle':
        default:
            if (!snapshot.voiceEnabled) {
                statusText = '状态：已暂停';
                dotClass = 'koe-panel-dot koe-panel-dot-disabled';
                iconOpacity = 150;
            } else {
                statusText = snapshot.hotkey
                    ? `状态：待机 (${snapshot.hotkey})`
                    : '状态：待机';
                dotClass = 'koe-panel-dot koe-panel-dot-ready';
            }
            break;
        }

        this._statusItem.label.text = statusText;
        this._dot.style_class = dotClass;
        this._icon.opacity = iconOpacity;

        this._syncingMenu = false;
    }

    destroy() {
        if (this._button) {
            this._button.destroy();
            this._button = null;
        }
        this._icon = null;
        this._dot = null;
        this._openItem = null;
        this._clipboardItem = null;
        this._statusItem = null;
        this._voiceSwitch = null;
        this._autoSubmitSwitch = null;
        this._autostartSwitch = null;
        this._diagItem = null;
        this._quitItem = null;
        this._actions = null;
    }
}

export default class KoeExtension extends Extension {
    enable() {
        this._enabled = true;
        this._stopWatchingMotion = watchMotion(() => {
            this._buddy?.syncMotion();
            this._capsule?.syncPulse();
        });
        this._proxy = null;
        this._proxySignalId = 0;
        this._proxyCancellable = null;
        this._watchId = 0;

        this._picker = new CompanionPicker();
        this._buddy = new VoiceBuddy(this._picker);
        this._picker.buddy = this._buddy;
        this._picker.item.menu.addMenuItem(this._buddy.item);
        this._clipboardBridge = new ClipboardBridge({
            picker: this._picker,
            serviceName: CLIPBOARD_BUS_NAME,
            objectPath: CLIPBOARD_OBJECT_PATH,
            interfaceName: CLIPBOARD_INTERFACE_NAME,
            popupWmClass: CLIPBOARD_POPUP_WM_CLASS,
            popupTitle: CLIPBOARD_POPUP_TITLE,
        });
        this._clipboardBridge.enable({enabled: false});

        this._capsule = new KoeCapsule(this._buddy);
        this._indicator = new KoeIndicator(this.uuid, {
            picker: this._picker,
            onOpenOrToggle: () => {
                if (this._proxy)
                    this._callMethod('ToggleWindow');
                else
                    this._launchKoe();
            },
            onOpenClipboard: () => {
                if (this._proxy)
                    this._callMethod('OpenClipboardPage');
                else
                    this._launchKoe();
            },
            onSetVoiceEnabled: enabled => {
                this._callMethod('SetVoiceEnabled', new GLib.Variant('(b)', [enabled]));
            },
            onSetAutoSubmit: enabled => {
                this._callMethod('SetAutoSubmit', new GLib.Variant('(b)', [enabled]));
            },
            onSetAutostart: enabled => {
                this._callMethod('SetAutostart', new GLib.Variant('(b)', [enabled]));
            },
            onShowDiagnostics: () => {
                this._callMethod('ShowDiagnostics');
            },
            onQuit: () => {
                this._callMethod('Quit');
            },
        });

        // The Shell destroys its UI group before draining pending events on
        // logout. Stop timers while their actors are still safe to release.
        this._groupDestroyId = Main.layoutManager.uiGroup.connect('destroy', () => this.disable());
        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._onNameAppeared(),
            () => this._onNameVanished()
        );
    }

    // Strictly synchronous disable() as required by GNOME Shell 51.
    disable() {
        if (!this._enabled)
            return;
        this._enabled = false;
        if (this._groupDestroyId) {
            Main.layoutManager.uiGroup.disconnect(this._groupDestroyId);
            this._groupDestroyId = 0;
        }
        this._stopWatchingMotion?.();
        this._stopWatchingMotion = null;

        this._picker?.dismiss();
        this._picker = null;
        this._clipboardBridge?.destroy();
        this._clipboardBridge = null;

        if (this._watchId !== 0) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }

        const hadProxy = this._proxy !== null;
        this._teardownProxy();

        if (hadProxy) {
            try {
                Gio.DBus.session.call(
                    BUS_NAME,
                    OBJECT_PATH,
                    INTERFACE_NAME,
                    'RegisterExtension',
                    new GLib.Variant('(b)', [false]),
                    null,
                    Gio.DBusCallFlags.NO_AUTO_START,
                    1000,
                    null,
                    null
                );
            } catch (_err) {
                // Best-effort fire-and-forget during synchronous disable().
            }
        }

        if (this._capsule) {
            this._capsule.destroy();
            this._capsule = null;
        }
        this._buddy?.destroy();
        this._buddy = null;

        if (this._indicator) {
            this._indicator.destroy();
            this._indicator = null;
        }
    }

    _onNameAppeared() {
        if (!this._enabled)
            return;

        this._teardownProxy();

        const cancellable = new Gio.Cancellable();
        this._proxyCancellable = cancellable;

        Gio.DBusProxy.new_for_bus(
            Gio.BusType.SESSION,
            Gio.DBusProxyFlags.DO_NOT_LOAD_PROPERTIES | Gio.DBusProxyFlags.DO_NOT_AUTO_START,
            null,
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE_NAME,
            cancellable,
            (_source, res) => {
                if (!this._enabled || cancellable.is_cancelled())
                    return;

                let proxy;
                try {
                    proxy = Gio.DBusProxy.new_for_bus_finish(res);
                } catch (err) {
                    if (!err.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.error(`[Koe] Failed to create D-Bus proxy: ${err.message}`);
                    return;
                }

                this._proxy = proxy;
                this._proxySignalId = proxy.connect(
                    'g-signal',
                    (_p, _senderName, signalName, parameters) => {
                        if (!this._enabled || signalName !== 'SnapshotChanged')
                            return;
                        const snapshot = unpackSnapshot(parameters);
                        if (snapshot)
                            this._applySnapshot(snapshot);
                    }
                );

                this._callMethod('RegisterExtension', new GLib.Variant('(b)', [true]));
                this._fetchSnapshot();
            }
        );
    }

    _onNameVanished() {
        if (!this._enabled)
            return;

        this._clipboardBridge?.preview?.close(false);
        this._clipboardBridge?.notes.clear();
        this._clipboardBridge?.setConfig({enabled: false});
        this._teardownProxy();
        this._capsule?.hide();
        this._indicator?.setOffline();
    }

    _teardownProxy() {
        if (this._proxyCancellable) {
            this._proxyCancellable.cancel();
            this._proxyCancellable = null;
        }
        if (this._proxy && this._proxySignalId !== 0) {
            this._proxy.disconnect(this._proxySignalId);
            this._proxySignalId = 0;
        }
        this._proxy = null;
    }

    _fetchSnapshot() {
        if (!this._proxy)
            return;

        const cancellable = this._proxyCancellable;
        this._proxy.call(
            'GetSnapshot',
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            DBUS_TIMEOUT_MS,
            cancellable,
            (proxy, res) => {
                if (!this._enabled || cancellable?.is_cancelled())
                    return;

                try {
                    const reply = proxy.call_finish(res);
                    const snapshot = unpackSnapshot(reply);
                    if (snapshot)
                        this._applySnapshot(snapshot);
                } catch (err) {
                    if (!err.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.error(`[Koe] GetSnapshot failed: ${err.message}`);
                }
            }
        );
    }

    _applySnapshot(snapshot) {
        if (snapshot.state === 'recording' || snapshot.state === 'connecting')
            this._picker?.dismiss();
        this._clipboardBridge?.updateVoiceState(snapshot);
        this._indicator?.updateSnapshot(snapshot);
        this._capsule?.update(snapshot);
    }

    _callMethod(methodName, params = null) {
        if (!this._proxy)
            return;

        const cancellable = this._proxyCancellable;
        this._proxy.call(
            methodName,
            params,
            Gio.DBusCallFlags.NO_AUTO_START,
            DBUS_TIMEOUT_MS,
            cancellable,
            (proxy, res) => {
                try {
                    proxy.call_finish(res);
                } catch (err) {
                    if (!err.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.error(`[Koe] D-Bus ${methodName} failed: ${err.message}`);
                }
            }
        );
    }

    _launchKoe() {
        try {
            Gio.Subprocess.new(['koe'], Gio.SubprocessFlags.NONE);
        } catch (err) {
            console.error(`[Koe] Failed to launch koe: ${err.message}`);
        }
    }
}
