%global debug_package %{nil}

Name:           koe
Version:        0.6.0
Release:        1%{?dist}
Summary:        Native GNOME Wayland voice-to-text input supporting 16 ASR providers and KOE-CopyLite

License:        LicenseRef-Koe-Strict-NC-2.0
URL:            https://github.com/SilverKurali/koe
Source0:        %{name}-%{version}.tar.gz

ExclusiveArch:  x86_64 aarch64

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  ImageMagick
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(libadwaita-1)

Requires:       gtk4
Requires:       gjs
Requires:       libadwaita
Requires:       pipewire-utils
Requires:       wl-clipboard
Recommends:     gnome-shell-extension-appindicator

%description
Koe is a lightweight, native GTK4 and Libadwaita desktop voice-to-text input
tool built exclusively for Fedora Linux 44-45 on GNOME Wayland (GNOME 50/51).
It captures speech over PipeWire, supports 16 built-in ASR providers across
real-time streaming, China/global cloud APIs, and local offline endpoints plus
the open Koe External ASR Protocol v1 (custom-command) plugin interface with
buffered automatic failover, displays live status and streaming transcripts in
a bundled GNOME Shell OSD capsule extension (koe@silverkurali.org), submits
recognized text into the focused window via /dev/uinput, and provides
integrated clipboard history powered by KOE-CopyLite (with native GNOME Shell
St overlay popup clipboardPopup.js, clipboardBridge.js, and GNOME
GlobalShortcuts v2 portal support) with double-layer suppression during
voice-to-text output.

%prep
%autosetup -n %{name}-%{version}

%build
# Fedora injects -Copt-level=3 and -Cstrip=none after Cargo's release profile.
# Keep the distribution's other flags, including its package notes and frame pointers.
export RUSTFLAGS="${RUSTFLAGS:-} -Copt-level=s -Cdebuginfo=0 -Cstrip=symbols"
# The GTK app reuses the installed icon. A regular cargo build remains standalone.
export KOE_PACKAGED_ICON="%{_datadir}/icons/hicolor/512x512/apps/org.silverkurali.Koe.png"
cargo build --manifest-path rust/Cargo.toml --release --locked --target-dir rust/target

%install
install -Dpm 0755 rust/target/release/koe \
    %{buildroot}%{_bindir}/koe

install -Dpm 0644 packaging/rpm/org.silverkurali.Koe.desktop \
    %{buildroot}%{_datadir}/applications/org.silverkurali.Koe.desktop

# Generate standard hicolor sizes from the same transparent artwork as the home page.
for size in 128 512; do
    dest="%{buildroot}%{_datadir}/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dest"
    magick packaging/gnome-extension/koe@silverkurali.org/companions/koe.png \
        -resize "${size}x${size}" -strip -define png:exclude-chunk=time "$dest/org.silverkurali.Koe.png"
done

install -Dpm 0644 packaging/rpm/org.silverkurali.Koe-symbolic.svg \
    %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg

install -Dpm 0644 packaging/rpm/org.silverkurali.Koe.metainfo.xml \
    %{buildroot}%{_datadir}/metainfo/org.silverkurali.Koe.metainfo.xml

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/metadata.json \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/metadata.json

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/extension.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/extension.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/clipboardBridge.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/clipboardBridge.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/clipboardPopup.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/clipboardPopup.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceClip.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceClip.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/fileSummary.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/fileSummary.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceFiles.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceFiles.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceSources.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceSources.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/projectHint.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/projectHint.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceCat.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCat.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceCatMotion.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCatMotion.js

# Keep one lossless copy of each sheet. Check decoded RGBA, including the
# color of fully transparent pixels, so the packer cannot discard detail.
dest="%{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/companions"
install -d "$dest"
set -o pipefail
for src in packaging/gnome-extension/koe@silverkurali.org/companions/*.png; do
    name=$(basename "$src" .png)
    if [ "$name" = koe ]; then
        install -pm 0644 "$src" "$dest/koe.png"
        continue
    fi
    out="$dest/$name.webp"
    magick "$src" -define webp:lossless=true -define webp:exact=true -quality 100 "$out"
    before=$(magick "$src" -depth 8 rgba:- | sha256sum)
    after=$(magick "$out" -depth 8 rgba:- | sha256sum)
    if [ "$before" != "$after" ]; then
        echo "Companion pixels changed during packaging: $name" >&2
        exit 1
    fi
done

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceActors.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceActors.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceCompanions.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCompanions.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceDelivery.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceDelivery.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceNotes.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceNotes.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceNativeNote.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceNativeNote.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/noteWindow.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/noteWindow.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceReactions.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceReactions.js
install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voiceBuddy.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceBuddy.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/voicePreview.js \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voicePreview.js

install -Dpm 0644 packaging/gnome-extension/koe@silverkurali.org/stylesheet.css \
    %{buildroot}%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/stylesheet.css

install -Dpm 0644 packaging/rpm/70-koe-uinput.rules \
    %{buildroot}/usr/lib/udev/rules.d/70-koe-uinput.rules

install -Dpm 0644 packaging/rpm/koe-uinput.conf \
    %{buildroot}/usr/lib/modules-load.d/koe-uinput.conf

%post
udevadm control --reload-rules >/dev/null 2>&1 || :
modprobe uinput >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=misc --sysname-match=uinput >/dev/null 2>&1 || :
gtk-update-icon-cache -q -t -f %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
update-desktop-database -q %{_datadir}/applications >/dev/null 2>&1 || :
cat <<'EOF'

[Koe] Fedora GNOME Wayland setup:
  1. Add your user to the input group (required for global hotkey):
       sudo usermod -aG input "$USER"
  2. Log out and log back in so group membership and the GNOME extension load.
  3. Enable the native GNOME Shell OSD capsule & top bar extension:
       gnome-extensions enable koe@silverkurali.org
  4. Verify your environment:
       koe --doctor

EOF

%postun
udevadm control --reload-rules >/dev/null 2>&1 || :
gtk-update-icon-cache -q -t -f %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
update-desktop-database -q %{_datadir}/applications >/dev/null 2>&1 || :

%files
%license LICENSE licenses
%doc README.md README.en.md CHANGELOG.md config.toml.example
%{_bindir}/koe
%{_datadir}/applications/org.silverkurali.Koe.desktop
%{_datadir}/icons/hicolor/128x128/apps/org.silverkurali.Koe.png
%{_datadir}/icons/hicolor/512x512/apps/org.silverkurali.Koe.png
%{_datadir}/icons/hicolor/symbolic/apps/org.silverkurali.Koe-symbolic.svg
%{_datadir}/metainfo/org.silverkurali.Koe.metainfo.xml
%dir %{_datadir}/gnome-shell/extensions/koe@silverkurali.org
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/metadata.json
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/extension.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/clipboardBridge.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/clipboardPopup.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceClip.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/fileSummary.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceFiles.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceSources.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/projectHint.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCat.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCatMotion.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/companions/
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceActors.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceCompanions.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceDelivery.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceNotes.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceNativeNote.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/noteWindow.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceReactions.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voiceBuddy.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/voicePreview.js
%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/stylesheet.css
/usr/lib/udev/rules.d/70-koe-uinput.rules
/usr/lib/modules-load.d/koe-uinput.conf

%changelog
* Sat Jan 02 2027 SilverKurali <silverkurali@gmail.com> - 0.6.0-1
- Add local voice commands, selection and file previews, and six companions.
- Rewind words and sentences, remember corrections locally and test mic levels.
- Refresh GTK and Shell surfaces and support dragging a note into another app.

* Sat Jan 02 2027 SilverKurali <silverkurali@gmail.com> - 0.5.0-1
- Expand to 16 built-in ASR providers across streaming, China/global cloud, and local offline endpoints (Doubao, iFlytek Spark/IAT, OpenAI Realtime, MOSS, Xiaomi MiMo/Token Plan, DashScope Qwen3-ASR, SiliconFlow, Gemini, OpenAI Whisper, Groq, Mistral Voxtral, Deepgram Nova-3, Local Whisper) plus the open Koe External ASR Protocol v1 (custom-command)
- Add buffered automatic failover from primary to backup ASR engine (chunked streaming replay and immediate failover on send_final error/timeout)
- Add single-pass custom text replacements editor with malformed-line feedback and snake_case identifier boundary protection
- Upgrade GTK4/Libadwaita UI to the unified 16-provider Voice Engine page with per-provider secret persistence, encrypted custom-command extra_env, stale async test guards, and HTTPS-only console launcher
- Harden URL/query redaction, loopback userinfo validation, HTTP body-cap status reporting, and on-demand failover PCM buffering
- Configure Cloudflare custom update domain (koe-update.silverkurali.top) with fallback and update license metadata to LicenseRef-Koe-Strict-NC-2.0

* Fri Jan 01 2027 SilverKurali <silverkurali@gmail.com> - 0.4.0-1
- Integrate KOE-CopyLite clipboard history sidebar page ("历史剪贴板") and native GNOME Shell St overlay popup (clipboardPopup.js, zero Dash-to-Dock conflict, GTK4 fallback when offline)
- Switch clipboard global shortcuts to GNOME's official XDG Desktop Portal GlobalShortcuts v2 (removing key-grab/toggle-message-tray hacks from clipboardBridge.js)
- Add a bottom-left "退出 Koe" full-exit button in the sidebar sharing the clean quit path
- Add double-layer voice-to-text clipboard anti-pollution suppression (750 ms post-restore cooldown + 3 s SHA-256 content hash suppression across paste_autotype and copy_clipboard)
- Add OpenClipboardPage Shell D-Bus method, top bar menu shortcut, and [clipboard] config section
- Add dynamic /dev/input evdev keyboard hotplug re-attach and SYN_DROPPED/disconnect key-state recovery

* Tue Dec 29 2026 SilverKurali <silverkurali@gmail.com> - 0.3.0-1
- Add Doubao 2.0 native semantic smoothing (enable_ddc) and dialog_ctx domain prompt + recent transcription memory
- Add zero-latency local sentence tidier (leading filler cleanup, CJK punctuation spacing, hotword canonical casing)
- Add multi-line hotword dictionary editor with one-click Vibe Coding preset pack, deduplication, and .txt import/export

* Tue Dec 29 2026 SilverKurali <silverkurali@gmail.com> - 0.2.2-1
- Fix permanent "Connecting" / "Testing..." hang caused by missing rustls CryptoProvider (enable and install ring provider without OpenSSL)
- Add drop/channel guards in VoiceCoordinator and GTK4 Test Connection UI so background task panics never wedge UI state

* Tue Dec 29 2026 SilverKurali <silverkurali@gmail.com> - 0.2.1-1
- Fix global hotkey rebinding (instant save & hot-reload, exact modifier-combo matching, XKB Meta_L mapping, and GNOME-friendly presets)
- Default Doubao Streaming ASR to 2.0 (volc.seedasr.sauc.duration) with built-in 2.0/1.0 preset selector
- Support Volcengine single X-Api-Key auth, live Test Connection button, 0x0F protocol error parsing, and empty-final silence completion

* Tue Dec 29 2026 SilverKurali <silverkurali@gmail.com> - 0.2.0-1
- Native GTK4 and Libadwaita GNOME Wayland app for Fedora 44-45
- Bundled GNOME Shell 50/51 OSD capsule and top bar extension (koe@silverkurali.org)
- Doubao Streaming ASR only, /dev/uinput udev rule (70-koe-uinput.rules), and modules-load config
