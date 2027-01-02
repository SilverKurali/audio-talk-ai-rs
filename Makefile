.PHONY: build release run doctor test clippy fmt-check check check-shell rpm clean

MANIFEST := rust/Cargo.toml

# Build debug binary
build:
	cargo build --manifest-path $(MANIFEST)

# Build optimized release binary (rust/target/release/koe)
release:
	cargo build --manifest-path $(MANIFEST) --release --locked

# Run Koe desktop app
run:
	cargo run --manifest-path $(MANIFEST) -p ata-cli

# Run Fedora 44-45 GNOME Wayland environment diagnostics
doctor:
	cargo run --manifest-path $(MANIFEST) -p ata-cli -- --doctor

# Run all workspace tests
test:
	cargo test --manifest-path $(MANIFEST) --workspace

# Run clippy with warnings denied
clippy:
	cargo clippy --manifest-path $(MANIFEST) --workspace --all-targets -- -D warnings

# Verify Rust formatting
fmt-check:
	cargo fmt --manifest-path $(MANIFEST) --all -- --check

# Full local verification (tests + clippy + packaging/extension checks)
check: test clippy
	node --check packaging/gnome-extension/koe@silverkurali.org/extension.js
	node --check packaging/gnome-extension/koe@silverkurali.org/clipboardBridge.js
	node --check packaging/gnome-extension/koe@silverkurali.org/clipboardPopup.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceClip.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceSources.js
	node --check packaging/gnome-extension/koe@silverkurali.org/projectHint.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceFiles.js
	node --check packaging/gnome-extension/koe@silverkurali.org/fileSummary.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceCat.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceCatMotion.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceActors.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceCompanions.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceDelivery.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceNotes.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceNativeNote.js
	node --check packaging/gnome-extension/koe@silverkurali.org/noteWindow.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceReactions.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voiceBuddy.js
	node --check packaging/gnome-extension/koe@silverkurali.org/voicePreview.js
	node --test tests/voiceClip.test.mjs tests/voiceSources.test.mjs tests/projectHint.test.mjs tests/voiceFiles.test.mjs tests/voiceCatMotion.test.mjs tests/voiceCompanions.test.mjs
	! rg -q 'async\s+disable\b' packaging/gnome-extension/koe@silverkurali.org/
	! rg -q 'vertical:\s*true' packaging/gnome-extension/koe@silverkurali.org/
	! rg -q 'global\.stage\.connect\(' packaging/gnome-extension/koe@silverkurali.org/
	! rg -q 'new\s+Gio\.BytesIcon\(' packaging/gnome-extension/koe@silverkurali.org/
	jq . packaging/gnome-extension/koe@silverkurali.org/metadata.json >/dev/null
	bash -n packaging/rpm/build-rpm.sh
	bash -n tests/gnome-shell.sh
	node --check tests/shellProbe.js

# Optional integration test on a Fedora workstation with Bubblewrap.
check-shell:
	bash tests/gnome-shell.sh

# Build Fedora RPM package (run on Fedora 44-45 or inside a Fedora container)
rpm:
	./packaging/rpm/build-rpm.sh

# Clean build outputs
clean:
	rm -rf build rust/target
