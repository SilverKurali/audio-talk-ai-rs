import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

export const DEFAULT_SERVICE_NAME = 'org.silverkurali.Koe.ClipboardBridge';
export const DEFAULT_OBJECT_PATH = '/org/silverkurali/Koe/ClipboardBridge';
export const DEFAULT_INTERFACE_NAME = 'org.silverkurali.Koe.ClipboardBridge';
export const DEFAULT_POPUP_WM_CLASS = 'org.silverkurali.KoeCopyLite';
export const DEFAULT_POPUP_TITLE = 'KOE-CopyLite';

const KEYBINDINGS_SCHEMA = 'org.gnome.shell.keybindings';
const TOGGLE_MESSAGE_TRAY_KEY = 'toggle-message-tray';
const SUPER_V_BINDING = '<Super>v';

const MAX_CLIPBOARD_BYTES = 10 * 1024 * 1024;
const MAX_READ_BYTES = MAX_CLIPBOARD_BYTES + 1;
const PASTE_DELAY_MS = 70;

const TERMINAL_WM_CLASSES = new Set([
    'org.gnome.ptyxis',
    'ptyxis',
    'org.gnome.terminal',
    'gnome-terminal',
    'gnome-terminal-server',
    'alacritty',
    'kitty',
    'foot',
    'footclient',
    'wezterm',
    'org.wezfurlong.wezterm',
    'ghostty',
    'com.mitchellh.ghostty',
    'konsole',
    'org.kde.konsole',
    'tilix',
    'com.gexperts.tilix',
]);

export function removeSuperVFromBindings(bindings) {
    if (!Array.isArray(bindings))
        return [];
    return bindings.filter(b => String(b).toLowerCase() !== SUPER_V_BINDING.toLowerCase());
}

export function addSuperVToBindings(bindings) {
    const list = Array.isArray(bindings) ? bindings.map(b => String(b)) : [];
    if (list.some(b => b.toLowerCase() === SUPER_V_BINDING.toLowerCase()))
        return [...list];
    return [SUPER_V_BINDING, ...list];
}

export function isTerminalWmClass(wmClass) {
    if (!wmClass)
        return false;
    return TERMINAL_WM_CLASSES.has(String(wmClass).trim().toLowerCase());
}

function buildInterfaceXml(interfaceName) {
    return `
<node>
  <interface name="${interfaceName}">
    <method name="GetClipboardFormats">
      <arg type="as" direction="out" name="mime_types"/>
    </method>
    <method name="ReadClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="out" name="bytes"/>
    </method>
    <method name="SetClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="in" name="bytes"/>
    </method>
    <method name="SetConfig">
      <arg type="b" direction="in" name="enabled"/>
      <arg type="b" direction="in" name="takeover_super_v"/>
      <arg type="b" direction="in" name="restore_on_disable"/>
    </method>
    <method name="RestoreSystemSuperV">
    </method>
    <method name="GetSuperVStatus">
      <arg type="b" direction="out" name="grabbed"/>
      <arg type="b" direction="out" name="taken_over_from_message_tray"/>
    </method>
    <method name="PositionPopup">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
    </method>
    <method name="ActivatePreviousWindow">
      <arg type="b" direction="out" name="activated"/>
      <arg type="b" direction="out" name="is_terminal"/>
    </method>
    <method name="PasteToPrevious">
      <arg type="b" direction="in" name="is_terminal"/>
      <arg type="b" direction="out" name="scheduled"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="as" name="mime_types"/>
    </signal>
    <signal name="ToggleRequested">
      <arg type="i" name="focused_x"/>
      <arg type="i" name="focused_y"/>
      <arg type="i" name="focused_w"/>
      <arg type="i" name="focused_h"/>
      <arg type="b" name="has_focused"/>
      <arg type="i" name="ptr_x"/>
      <arg type="i" name="ptr_y"/>
      <arg type="i" name="wa_x"/>
      <arg type="i" name="wa_y"/>
      <arg type="i" name="wa_w"/>
      <arg type="i" name="wa_h"/>
    </signal>
  </interface>
</node>`;
}

function matchesPopupWindow(win, popupWmClass, popupTitle) {
    if (!win)
        return false;
    const title = win.get_title?.() ?? '';
    if (popupTitle && title !== popupTitle)
        return false;
    const wmClass = win.get_wm_class?.() ?? '';
    if (!popupWmClass)
        return true;
    return wmClass.toLowerCase() === popupWmClass.toLowerCase();
}

function isWindowAlive(win) {
    if (!win)
        return false;
    try {
        return global.display.list_all_windows().includes(win);
    } catch {
        return false;
    }
}

export class ClipboardBridge {
    constructor({
        serviceName = DEFAULT_SERVICE_NAME,
        objectPath = DEFAULT_OBJECT_PATH,
        interfaceName = DEFAULT_INTERFACE_NAME,
        popupWmClass = DEFAULT_POPUP_WM_CLASS,
        popupTitle = DEFAULT_POPUP_TITLE,
        onToggleShortcut = null,
        onClipboardChanged = null,
        onToggleRequested = null,
    } = {}) {
        this._serviceName = serviceName;
        this._objectPath = objectPath;
        this._interfaceName = interfaceName;
        this._popupWmClass = popupWmClass;
        this._popupTitle = popupTitle;
        this._onToggleShortcut = onToggleShortcut;
        this._onClipboardChanged = onClipboardChanged;
        this._onToggleRequested = onToggleRequested;

        this._enabled = false;
        this._takeoverSuperV = false;
        this._takenOverFromMessageTray = false;
        this._destroyed = false;

        this._grabActionId = Meta.KeyBindingAction.NONE;
        this._grabName = null;

        this._selection = null;
        this._selectionChangedId = 0;
        this._accelActivatedId = 0;
        this._focusWindowId = 0;
        this._windowCreatedId = 0;
        this._windowMapId = 0;

        this._prevWindow = null;
        this._prevWindowUnmanagedId = 0;
        this._pendingPosition = null;
        this._windowWatchers = new Map();

        this._ownSources = new WeakSet();
        this._cancellables = new Set();
        this._pasteTimeoutId = 0;
        this._positionIdleId = 0;
        this._virtualKeyboard = null;

        this._dbusImpl = null;
        this._busOwnerId = 0;
        this._keybindingsSettings = null;
    }

    enable({enabled = true, takeoverSuperV = true} = {}) {
        this._destroyed = false;
        this._enabled = Boolean(enabled);
        this._takeoverSuperV = Boolean(takeoverSuperV);

        this._exportDbus();
        this._connectSelection();
        this._connectDisplaySignals();

        const currentFocus = global.display.get_focus_window();
        if (currentFocus && !matchesPopupWindow(currentFocus, this._popupWmClass, this._popupTitle))
            this._setPrevWindow(currentFocus);

        if (this._enabled && this._takeoverSuperV)
            this.takeoverSuperV();
    }

    setConfig({enabled, takeoverSuperV, restoreOnDisable} = {}) {
        if (this._destroyed)
            return;
        this._enabled = Boolean(enabled);
        this._takeoverSuperV = Boolean(takeoverSuperV);

        if (this._enabled && this._takeoverSuperV) {
            this.takeoverSuperV();
        } else {
            this._ungrabSuperV();
            if (restoreOnDisable)
                this.restoreSuperV();
        }
    }

    /**
     * Strictly synchronous cleanup invoked on extension disable (including screen lock).
     * Never mutates `org.gnome.shell.keybindings toggle-message-tray`.
     */
    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;
        this._enabled = false;

        this._ungrabSuperV();
        this._clearTimers();
        this._cancelPendingReads();
        this._disconnectSignals();
        this._clearPrevWindow();
        this._clearWindowWatchers();
        this._unexportDbus();

        this._pendingPosition = null;
        this._virtualKeyboard = null;
        this._selection = null;
        this._keybindingsSettings = null;
    }

    getClipboardFormats() {
        if (!this._selection)
            this._selection = global.display.get_selection();
        return this._selection.get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD) ?? [];
    }

    readClipboard(mime) {
        return new Promise((resolve, reject) => {
            this._readClipboardBytes(mime, (err, gbytes) => {
                if (err) {
                    reject(err);
                    return;
                }
                resolve(gbytes.toArray());
            });
        });
    }

    setClipboard(mime, bytes) {
        if (!this._selection)
            this._selection = global.display.get_selection();
        const u8 = bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes);
        const gbytes = GLib.Bytes.new(u8);
        const source = Meta.SelectionSourceMemory.new(mime, gbytes);
        this._ownSources.add(source);
        this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
    }

    positionPopupWindow(x, y) {
        const target = {x: Math.trunc(x), y: Math.trunc(y)};
        this._pendingPosition = target;

        if (this._positionIdleId !== 0) {
            GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = 0;
        }

        for (const win of global.display.list_all_windows()) {
            if (matchesPopupWindow(win, this._popupWmClass, this._popupTitle)) {
                win.move_frame(false, target.x, target.y);
                break;
            }
        }
    }

    activatePreviousWindow() {
        const win = this._prevWindow;
        if (!win || !isWindowAlive(win)) {
            this._clearPrevWindow();
            return {activated: false, isTerminal: false};
        }
        win.activate(global.get_current_time());
        return {
            activated: true,
            isTerminal: isTerminalWmClass(win.get_wm_class?.() ?? ''),
        };
    }

    pasteViaVirtualKeyboard(isTerminal) {
        if (this._destroyed)
            return false;

        const win = this._prevWindow;
        if (!win || !isWindowAlive(win)) {
            this._clearPrevWindow();
            return false;
        }

        if (global.display.get_focus_window() !== win)
            win.activate(global.get_current_time());

        if (this._pasteTimeoutId !== 0) {
            GLib.Source.remove(this._pasteTimeoutId);
            this._pasteTimeoutId = 0;
        }

        const useShift = Boolean(isTerminal);
        this._pasteTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_DELAY_MS, () => {
            this._pasteTimeoutId = 0;
            if (this._destroyed)
                return GLib.SOURCE_REMOVE;
            this._emitPasteChord(useShift);
            return GLib.SOURCE_REMOVE;
        });

        return true;
    }

    takeoverSuperV() {
        if (this._destroyed)
            return false;

        const settings = this._getKeybindingsSettings();
        const current = settings.get_strv(TOGGLE_MESSAGE_TRAY_KEY);
        const next = removeSuperVFromBindings(current);
        if (next.length !== current.length) {
            settings.set_strv(TOGGLE_MESSAGE_TRAY_KEY, next);
            Gio.Settings.sync();
            this._takenOverFromMessageTray = true;
        } else if (!current.some(b => String(b).toLowerCase() === SUPER_V_BINDING.toLowerCase())) {
            this._takenOverFromMessageTray = true;
        }

        return this._grabSuperV();
    }

    restoreSuperV() {
        this._ungrabSuperV();

        const settings = this._getKeybindingsSettings();
        const current = settings.get_strv(TOGGLE_MESSAGE_TRAY_KEY);
        const next = addSuperVToBindings(current);
        if (next.length !== current.length) {
            settings.set_strv(TOGGLE_MESSAGE_TRAY_KEY, next);
            Gio.Settings.sync();
        }
        this._takenOverFromMessageTray = false;
    }

    _getKeybindingsSettings() {
        if (!this._keybindingsSettings)
            this._keybindingsSettings = new Gio.Settings({schema_id: KEYBINDINGS_SCHEMA});
        return this._keybindingsSettings;
    }

    _grabSuperV() {
        if (this._grabActionId !== Meta.KeyBindingAction.NONE)
            return true;

        const actionId = global.display.grab_accelerator(
            SUPER_V_BINDING,
            Meta.KeyBindingFlags.NONE
        );
        if (actionId === Meta.KeyBindingAction.NONE) {
            console.warn(`[KOE-CopyLite] Failed to grab ${SUPER_V_BINDING}`);
            return false;
        }

        this._grabActionId = actionId;
        const name = Meta.external_binding_name_for_action(actionId);
        this._grabName = name;
        if (name) {
            Main.wm.allowKeybinding(
                name,
                Shell.ActionMode.NORMAL | Shell.ActionMode.POPUP
            );
        }
        return true;
    }

    _ungrabSuperV() {
        if (this._grabActionId === Meta.KeyBindingAction.NONE)
            return;

        if (this._grabName) {
            try {
                Main.wm.allowKeybinding(this._grabName, Shell.ActionMode.NONE);
            } catch {
                // Ignore during Shell teardown.
            }
            this._grabName = null;
        }

        try {
            global.display.ungrab_accelerator(this._grabActionId);
        } catch {
            // Ignore during Shell teardown.
        }
        this._grabActionId = Meta.KeyBindingAction.NONE;
    }

    _connectSelection() {
        this._selection = global.display.get_selection();
        this._selectionChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType, source) => {
                if (this._destroyed || !this._enabled)
                    return;
                if (selectionType !== Meta.SelectionType.SELECTION_CLIPBOARD)
                    return;
                if (source && this._ownSources.has(source))
                    return;

                const mimes = this._selection.get_mimetypes(
                    Meta.SelectionType.SELECTION_CLIPBOARD
                ) ?? [];
                this._onClipboardChanged?.(mimes);
                this._emitSignal('ClipboardChanged', new GLib.Variant('(as)', [mimes]));
            }
        );
    }

    _connectDisplaySignals() {
        this._accelActivatedId = global.display.connect(
            'accelerator-activated',
            (_display, action) => {
                if (this._destroyed || !this._enabled)
                    return;
                if (action !== this._grabActionId)
                    return;
                this._handleToggleActivated();
            }
        );

        this._focusWindowId = global.display.connect('notify::focus-window', () => {
            if (this._destroyed)
                return;
            const win = global.display.get_focus_window();
            if (win && !matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                this._setPrevWindow(win);
        });

        this._windowCreatedId = global.display.connect('window-created', (_display, win) => {
            if (this._destroyed || !this._pendingPosition)
                return;
            this._watchWindowForPosition(win);
        });

        this._windowMapId = global.window_manager.connect('map', (_wm, actor) => {
            if (this._destroyed || !this._pendingPosition)
                return;
            const win = actor?.meta_window;
            if (!matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                return;

            const pending = this._pendingPosition;
            win.move_frame(false, pending.x, pending.y);

            if (this._positionIdleId !== 0)
                GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                this._positionIdleId = 0;
                if (!this._destroyed && this._pendingPosition === pending && isWindowAlive(win)) {
                    win.move_frame(false, pending.x, pending.y);
                    this._pendingPosition = null;
                }
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    _handleToggleActivated() {
        const focused = global.display.get_focus_window();
        const hasFocused = Boolean(
            focused && !matchesPopupWindow(focused, this._popupWmClass, this._popupTitle)
        );
        if (hasFocused)
            this._setPrevWindow(focused);

        const focusedRect = hasFocused
            ? focused.get_frame_rect()
            : {x: 0, y: 0, width: 0, height: 0};
        const [ptrX, ptrY] = global.get_pointer();

        let monitorIdx;
        if (hasFocused) {
            monitorIdx = global.display.get_monitor_index_for_rect(focusedRect);
        } else {
            monitorIdx = global.display.get_current_monitor();
        }
        if (monitorIdx < 0)
            monitorIdx = global.display.get_primary_monitor();

        const workspace = global.workspace_manager.get_active_workspace();
        const workArea = workspace.get_work_area_for_monitor(monitorIdx);

        const payload = {
            focusedX: focusedRect.x,
            focusedY: focusedRect.y,
            focusedW: focusedRect.width,
            focusedH: focusedRect.height,
            hasFocused,
            ptrX,
            ptrY,
            waX: workArea.x,
            waY: workArea.y,
            waW: workArea.width,
            waH: workArea.height,
        };

        this._onToggleShortcut?.(payload);
        this._onToggleRequested?.(payload);
        this._emitSignal(
            'ToggleRequested',
            new GLib.Variant('(iiiibiiiiii)', [
                payload.focusedX,
                payload.focusedY,
                payload.focusedW,
                payload.focusedH,
                payload.hasFocused,
                payload.ptrX,
                payload.ptrY,
                payload.waX,
                payload.waY,
                payload.waW,
                payload.waH,
            ])
        );
    }

    _watchWindowForPosition(win) {
        if (!win)
            return;

        const applyIfMatching = () => {
            if (this._destroyed || !this._pendingPosition)
                return false;
            if (!matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                return false;
            win.move_frame(false, this._pendingPosition.x, this._pendingPosition.y);
            return true;
        };

        if (applyIfMatching())
            return;
        if (this._windowWatchers.has(win))
            return;

        const detach = () => {
            const ids = this._windowWatchers.get(win);
            if (!ids)
                return;
            this._windowWatchers.delete(win);
            for (const id of ids) {
                try {
                    win.disconnect(id);
                } catch {
                    // Window may already be finalized.
                }
            }
        };

        const ids = [
            win.connect('notify::title', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('notify::wm-class', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('shown', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('unmanaged', detach),
        ];
        this._windowWatchers.set(win, ids);
    }

    _setPrevWindow(win) {
        if (this._prevWindow === win)
            return;
        this._clearPrevWindow();
        this._prevWindow = win;
        this._prevWindowUnmanagedId = win.connect('unmanaged', () => {
            if (this._prevWindow === win) {
                this._prevWindow = null;
                this._prevWindowUnmanagedId = 0;
            }
        });
    }

    _clearPrevWindow() {
        if (this._prevWindow && this._prevWindowUnmanagedId !== 0) {
            try {
                this._prevWindow.disconnect(this._prevWindowUnmanagedId);
            } catch {
                // Window may already be finalized.
            }
        }
        this._prevWindow = null;
        this._prevWindowUnmanagedId = 0;
    }

    _clearWindowWatchers() {
        for (const [win, ids] of this._windowWatchers.entries()) {
            for (const id of ids) {
                try {
                    win.disconnect(id);
                } catch {
                    // Window may already be finalized.
                }
            }
        }
        this._windowWatchers.clear();
    }

    _readClipboardBytes(mime, done) {
        if (this._destroyed) {
            done(new Error('bridge destroyed'), null);
            return;
        }
        const formats = this.getClipboardFormats();
        if (!formats.includes(mime)) {
            done(new Error(`MIME type not offered: ${mime}`), null);
            return;
        }

        const outStream = Gio.MemoryOutputStream.new_resizable();
        const cancellable = new Gio.Cancellable();
        this._cancellables.add(cancellable);

        this._selection.transfer_async(
            Meta.SelectionType.SELECTION_CLIPBOARD,
            mime,
            MAX_READ_BYTES,
            outStream,
            cancellable,
            (sel, res) => {
                this._cancellables.delete(cancellable);
                try {
                    sel.transfer_finish(res);
                } catch (err) {
                    try {
                        outStream.close(null);
                    } catch {
                        // Ignore close errors after cancelled/failed transfer.
                    }
                    done(err, null);
                    return;
                }

                try {
                    outStream.close(null);
                } catch (err) {
                    done(err, null);
                    return;
                }

                if (this._destroyed || cancellable.is_cancelled()) {
                    done(new Error('clipboard read cancelled'), null);
                    return;
                }

                const gbytes = outStream.steal_as_bytes();
                if (gbytes.get_size() > MAX_CLIPBOARD_BYTES) {
                    done(new Error('clipboard payload exceeds 10 MiB limit'), null);
                    return;
                }
                done(null, gbytes);
            }
        );
    }

    _emitPasteChord(useShift) {
        try {
            if (!this._virtualKeyboard) {
                const seat = global.stage.context.get_backend().get_default_seat();
                this._virtualKeyboard = seat.create_virtual_device(
                    Clutter.InputDeviceType.KEYBOARD_DEVICE
                );
            }
        } catch (err) {
            console.error(`[KOE-CopyLite] Failed to create virtual keyboard: ${err.message}`);
            return;
        }

        const kb = this._virtualKeyboard;
        const press = keyval => kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.PRESSED);
        const release = keyval => kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.RELEASED);

        press(Clutter.KEY_Control_L);
        try {
            if (useShift) {
                press(Clutter.KEY_Shift_L);
                try {
                    press(Clutter.KEY_V);
                    release(Clutter.KEY_V);
                } finally {
                    release(Clutter.KEY_Shift_L);
                }
            } else {
                press(Clutter.KEY_v);
                release(Clutter.KEY_v);
            }
        } finally {
            release(Clutter.KEY_Control_L);
        }
    }

    _exportDbus() {
        const self = this;
        const handler = {
            GetClipboardFormats() {
                return self.getClipboardFormats();
            },
            ReadClipboardAsync([mime], invocation) {
                self._readClipboardBytes(mime, (err, gbytes) => {
                    if (err) {
                        invocation.return_dbus_error(
                            `${self._interfaceName}.ReadError`,
                            err.message ?? String(err)
                        );
                        return;
                    }
                    const byteVariant = GLib.Variant.new_from_bytes(
                        new GLib.VariantType('ay'),
                        gbytes,
                        true
                    );
                    invocation.return_value(GLib.Variant.new_tuple([byteVariant]));
                });
            },
            SetClipboard(mime, bytes) {
                self.setClipboard(mime, bytes);
            },
            SetConfig(enabled, takeoverSuperV, restoreOnDisable) {
                self.setConfig({enabled, takeoverSuperV, restoreOnDisable});
            },
            RestoreSystemSuperV() {
                self.restoreSuperV();
            },
            GetSuperVStatus() {
                return [
                    self._grabActionId !== Meta.KeyBindingAction.NONE,
                    self._takenOverFromMessageTray,
                ];
            },
            PositionPopup(x, y) {
                self.positionPopupWindow(x, y);
            },
            ActivatePreviousWindow() {
                const {activated, isTerminal} = self.activatePreviousWindow();
                return [activated, isTerminal];
            },
            PasteToPrevious(isTerminal) {
                return self.pasteViaVirtualKeyboard(isTerminal);
            },
        };

        this._dbusImpl = Gio.DBusExportedObject.wrapJSObject(
            buildInterfaceXml(this._interfaceName),
            handler
        );
        this._dbusImpl.export(Gio.DBus.session, this._objectPath);

        this._busOwnerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            this._serviceName,
            Gio.BusNameOwnerFlags.ALLOW_REPLACEMENT | Gio.BusNameOwnerFlags.REPLACE,
            null,
            null,
            null
        );
    }

    _unexportDbus() {
        if (this._busOwnerId !== 0) {
            Gio.bus_unown_name(this._busOwnerId);
            this._busOwnerId = 0;
        }
        if (this._dbusImpl) {
            try {
                this._dbusImpl.unexport();
            } catch {
                // Ignore during teardown.
            }
            this._dbusImpl = null;
        }
    }

    _emitSignal(name, variant) {
        if (!this._dbusImpl || this._destroyed)
            return;
        this._dbusImpl.emit_signal(name, variant);
    }

    _cancelPendingReads() {
        for (const cancellable of this._cancellables)
            cancellable.cancel();
        this._cancellables.clear();
    }

    _clearTimers() {
        if (this._pasteTimeoutId !== 0) {
            GLib.Source.remove(this._pasteTimeoutId);
            this._pasteTimeoutId = 0;
        }
        if (this._positionIdleId !== 0) {
            GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = 0;
        }
    }

    _disconnectSignals() {
        if (this._selection && this._selectionChangedId !== 0) {
            this._selection.disconnect(this._selectionChangedId);
            this._selectionChangedId = 0;
        }
        if (this._accelActivatedId !== 0) {
            global.display.disconnect(this._accelActivatedId);
            this._accelActivatedId = 0;
        }
        if (this._focusWindowId !== 0) {
            global.display.disconnect(this._focusWindowId);
            this._focusWindowId = 0;
        }
        if (this._windowCreatedId !== 0) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = 0;
        }
        if (this._windowMapId !== 0) {
            global.window_manager.disconnect(this._windowMapId);
            this._windowMapId = 0;
        }
    }
}
