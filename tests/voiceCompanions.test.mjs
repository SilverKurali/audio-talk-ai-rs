import assert from 'node:assert/strict';
import test from 'node:test';
import {readFileSync} from 'node:fs';
import {sheets, spritePose} from '../packaging/gnome-extension/koe@silverkurali.org/voiceActors.js';
import {companions, companionFor, selectableCompanion, companionMotion, animationSlot} from '../packaging/gnome-extension/koe@silverkurali.org/voiceCompanions.js';
import {deliveryMotion} from '../packaging/gnome-extension/koe@silverkurali.org/voiceCatMotion.js';

const cast = ['cat', 'gemini', 'chatgpt', 'deepseek', 'claude', 'grok'];
test('KOE Cat remains the default, even with a stale preference', () => {
    assert.deepEqual(companions.map(c => c.id), cast);
    for (const unknown of [undefined, null, '', 'missing', '__proto__'])
        assert.equal(companionFor(unknown).id, 'cat');
    for (const id of cast)
        assert.equal(companionFor(id).id, id);
    const params = [640, 123, -72, true];
    assert.deepEqual(companionMotion('cat', ...params).pose(835), deliveryMotion(...params).pose(835));
});

test('plain dictation never summons a character, mixed slots use the first cat command', () => {
    assert.equal(animationSlot(['插入刚才那条']), -1);
    assert.equal(animationSlot(['插入刚才那条', '猫猫，叼过来', '猫猫叼过来']), 1);
    assert.equal(animationSlot(['猫猫安静贴', '小白，快递到'], [false, true]), 1);
    assert.equal(animationSlot(['猫猫安静贴'], [false]), -1);
    assert.equal(animationSlot(['帮我带上这段'], [true]), 0);
});

test('all five deliver to either edge or the middle without teleporting', () => {
    for (const id of cast.slice(1)) {
        for (const [width, x, y] of [[700, 46, -90], [700, 646, -255], [325, 161, -100]]) {
            const {pose, toss, land, duration} = companionMotion(id, width, x, y, true);
            assert.ok(toss > 1000 && land - toss >= 600 && duration - land >= 700);
            assert.equal(pose(0).visible, 0);
            assert.equal(pose(duration).visible, 0);
            assert.ok(pose(land + 280).cheer > 0.9);
            assert.ok(pose(land).glow > 0.8);
            assert.ok(Math.abs(pose(land).note.x - x) < 0.001);
            assert.ok(Math.abs(pose(land).note.y - y) < 0.001);
            for (let t = 0; t < duration; t += 16) {
                const a = pose(t), b = pose(t + 16);
                assert.ok(a.x >= 60 && a.x <= width - 60, id + ' clips the edge');
                assert.ok(Math.hypot(a.x - b.x, a.y - b.y) < 12, id + ' jumps at ' + t);
                assert.ok(Math.hypot(a.note.x - b.note.x, a.note.y - b.note.y) < 17,
                    id + ' note jumps at ' + t);
                if (t > toss && a.note.y < a.y + 8 && a.note.y > a.y - 45)
                    assert.ok(Math.abs(a.note.x - a.x) > 35, id + ' hides face at ' + t);
            }
        }
    }
});

test('empty hands get a puzzled reaction without a note, success gesture or glow', () => {
    for (const id of cast.slice(1)) {
        const {pose, land, duration} = companionMotion(id, 680, 380, -100, false);
        assert.ok(pose(land).puzzle > 0.9);
        for (let t = 0; t <= duration; t += 12) {
            const p = pose(t);
            assert.equal(p.note, null);
            assert.equal(p.glow + p.cheer, 0);
        }
    }
});

test('poses tell a complete visual story and never celebrate a failed fetch', () => {
    for (const id of cast.slice(1)) {
        const yes = companionMotion(id, 670, 178, -90, true);
        const no = companionMotion(id, 670, 178, -90, false);
        const frames = m => new Set(Array.from({length: Math.ceil(m.duration / 10)}, (_, i) => m.pose(10 * i).frame));
        assert.deepEqual([...frames(yes)].sort(), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert.equal(no.pose(no.land).frame, 8);
        for (const frame of [4, 5, 6, 7])
            assert.ok(!frames(no).has(frame));
        assert.equal(yes.pose(yes.toss).frame, 5);
        assert.equal(yes.pose(yes.land + 280).frame, 7);
    }
});

test('specific prop effects only appear when a real note launches', () => {
    for (const id of cast.slice(1)) {
        const play = companionMotion(id, 680, 540, -62, true);
        assert.equal(play.pose(play.toss).gate > .9, id === 'gemini');
        assert.equal(play.pose(play.toss).impact > .9, id === 'grok');
        const empty = companionMotion(id, 680, 540, -62, false);
        assert.equal(empty.pose(empty.toss).gate + empty.pose(empty.toss).impact, 0);
    }
});

test('every costume has nine valid full-colour transparent drawings in the RPM', () => {
    const spec = readFileSync(new URL('../packaging/rpm/koe.spec', import.meta.url), 'utf8');
    assert.match(spec, /koe@silverkurali\.org\/companions\/\*\.png/);
    for (const id of cast.slice(1)) {
        const sheet = sheets[id];
        const path = new URL('../packaging/gnome-extension/koe@silverkurali.org/companions/' + id + '.png', import.meta.url);
        const png = readFileSync(path);
        assert.equal(png.toString('ascii', 1, 4), 'PNG');
        assert.equal(png[25], 6, id + ' requires RGBA');
        assert.deepEqual(sheet.size, [png.readUInt32BE(16), png.readUInt32BE(20)]);
        assert.equal(sheet.anchors.length, 9);
        for (let frame = 0; frame < 9; frame++) {
            for (const dir of [-1, 1]) {
                const sprite = spritePose({id, frame, x: 230, y: 88, dir});
                const [left, top, w, h] = sprite.clip;
                const [cx, base, height] = sheet.anchors[frame];
                assert.ok(left >= 0 && top >= 0 && left + w <= sheet.size[0] && top + h <= sheet.size[1]);
                assert.ok(cx > left && cx < left + w && base > top && base <= top + h);
                assert.ok(height > 200 && height <= h + 10);
                assert.ok(Math.abs(sprite.left + sprite.scaleX * cx - 230) < .01);
                assert.ok(Math.abs(sprite.top + sprite.scaleY * base - 162) < .01);
                assert.equal(Math.abs(sprite.scaleX), sprite.scaleY);
            }
        }
    }
});

const reactions = () => import('../packaging/gnome-extension/koe@silverkurali.org/voiceReactions.js');
test('capsule events do not repeat rewind on each ASR partial or change ordinary insertion', async () => {
    const {voiceReaction} = await reactions();
    const hearing = {capsuleEnabled: true, voiceEnabled: true, state: 'recording'};
    const key = '已倒带 · 四点';
    assert.equal(voiceReaction(hearing, false), 'listen');
    assert.equal(voiceReaction({...hearing, detail: key}, true), 'rewind');
    assert.equal(voiceReaction({...hearing, detail: key}, false), 'listen');
    for (const state of ['connecting', 'stopping', 'stopping_delayed'])
        assert.equal(voiceReaction({...hearing, state}, true), 'think');
    for (const state of ['idle', 'doctor_error', 'error'])
        assert.equal(voiceReaction({...hearing, state}, true), null);
    assert.equal(voiceReaction({...hearing, capsuleEnabled: false}, false), null);
    assert.equal(voiceReaction({...hearing, voiceEnabled: false}, false), null);
    assert.equal(animationSlot(['插入刚才那条']), -1);
});

test('three deliberate quick taps unlock one surprise, using a bounded time window', async () => {
    const {TapSequence} = await reactions();
    const taps = new TapSequence();
    assert.deepEqual([0, 300, 570, 800, 2400, 2700, 3501].map(t => taps.press(t)),
        ['tap', 'tap', 'secret', 'tap', 'tap', 'tap', 'tap']);
    taps.reset();
    assert.equal(taps.press(3620), 'tap');
    assert.equal(taps.press(3710), 'tap');
    assert.equal(taps.press(3990), 'secret');
});

test('body gestures have separate key drawings and bounded motion for every companion', async () => {
    const {reactionPose} = await reactions();
    const expected = {idle: 0, listen: 1, think: 3, rewind: 4, carry: 6, tap: 7, secret: 8};
    for (const id of cast) {
        const seen = new Set();
        for (const [mode, key] of Object.entries(expected)) {
            const frames = new Set(), poses = [];
            for (let ms = 0; ms < 3100; ms += 40) {
                const p = reactionPose(id, mode, ms);
                assert.ok(Math.abs(p.x - 100) < 32 && Math.abs(p.y - 100) < 25);
                assert.ok(Math.abs(p.angle) <= 18);
                frames.add(p.frame);
                seen.add(p.frame);
                poses.push(p);
            }
            assert.ok(frames.has(key), mode);
            assert.ok(poses.some(p => Math.abs(p.y - poses[0].y) > 1), id + ' ' + mode);
            if (id === 'cat')
                assert.ok(poses.some(p => Number.isFinite(p.cat.tail) && p.cat.tail !== 0));
        }
        assert.deepEqual([...seen].sort(), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }
});

test('action atlases have 9 measured, unclipped RGBA frames per character', async () => {
    const {reactions: art, reactionSprite} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceActors.js');
    for (const id of cast.slice(1)) {
        const png = readFileSync(new URL('../packaging/gnome-extension/koe@silverkurali.org/companions/' + id + '-actions.png', import.meta.url));
        assert.equal(png[25], 6);
        assert.deepEqual(art[id].size, [png.readUInt32BE(16), png.readUInt32BE(20)]);
        for (let frame = 0; frame < 9; frame++) {
            const p = reactionSprite({id, frame, x: 100, y: 100});
            const [x, y, w, h] = p.clip;
            assert.ok(x >= 0 && y >= 0 && x + w <= art[id].size[0] && y + h <= art[id].size[1]);
            assert.ok(w > 185 && h > 215 && p.scaleY === p.scaleX);
            const [cx, floor, height] = art[id].anchors[frame];
            assert.ok(cx > x && cx < x + w && floor <= y + h && floor - height >= y - 8);
            assert.ok(Math.abs(p.top + floor * p.scaleY - 174) < .01);
        }
    }
});

test('capsule names an active private field without echoing arbitrary detail', async () => {
    const {recordingLabel} = await reactions();
    assert.equal(recordingLabel({detail: '填表中 · 只写入当前项'}), '正在填表');
    assert.equal(recordingLabel({detail: '已纠正 · Wayland'}), '正在录音');
    assert.equal(recordingLabel({detail: '普通句子包含填表中'}), '正在录音');
    assert.equal(recordingLabel({}), '正在录音');
});

test('only live time and term corrections get a temporary caption', async () => {
    const {correctionLabel} = await reactions();
    for (const detail of ['已纠正 · Wayland', '已倒带 · 四点']) {
        assert.equal(correctionLabel({state: 'recording', detail}), detail);
        assert.equal(correctionLabel({state: 'error', detail}), '');
        assert.equal(correctionLabel({state: 'stopping', detail}), '');
    }
    assert.equal(correctionLabel({state: 'recording', detail: '录音中'}), '');
    assert.equal(correctionLabel({state: 'recording'}), '');
});

test('native note drag support ships its GTK client, host and KOE cat in both RPM targets', () => {
    const root = new URL('../packaging/gnome-extension/koe@silverkurali.org/', import.meta.url);
    const spec = readFileSync(new URL('../packaging/rpm/koe.spec', import.meta.url), 'utf8');
    const ci = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8');
    for (const file of ['voiceNativeNote.js', 'noteWindow.js']) {
        assert.ok(readFileSync(new URL(file, root)).length > 0);
        assert.ok(spec.includes('packaging/gnome-extension/koe@silverkurali.org/' + file));
        assert.ok(spec.includes('%{_datadir}/gnome-shell/extensions/koe@silverkurali.org/' + file));
        assert.ok(ci.includes('/usr/share/gnome-shell/extensions/koe@silverkurali.org/' + file));
    }
    assert.ok(readFileSync(new URL('companions/koe.png', root)).length > 10000);
    assert.match(spec, /^Requires:\s+gjs$/m);
});

test('voice page and Shell agree on the six first frames, only registered IDs can be selected', () => {
    const rust = readFileSync(new URL('../rust/crates/ata-app/src/companions.rs', import.meta.url), 'utf8');
    for (const {id, name} of companions) {
        const width = sheets[id]?.columns[1] ?? 0;
        const height = sheets[id]?.rows[1] ?? 0;
        assert.ok(rust.includes(`("${id}", "${name}", ${width}, ${height})`), id);
        assert.equal(selectableCompanion(id)?.id, id);
    }
    for (const id of ['../cat', 'not-a-role', '', null])
        assert.equal(selectableCompanion(id), undefined);
});

test('Koe packages native launcher artwork and a compact symbolic waveform', () => {
    const root = new URL('../packaging/rpm/', import.meta.url);
    const spec = readFileSync(new URL('koe.spec', root), 'utf8');
    const ci = readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8');
    for (const size of [128, 512]) {
        const path = `/icons/hicolor/${size}x${size}/apps/org.silverkurali.Koe.png`;
        assert.ok(spec.includes(path));
        assert.ok(ci.includes(path));
    }
    assert.ok(spec.includes('companions/koe.png'));
    const symbolic = readFileSync(new URL('org.silverkurali.Koe-symbolic.svg', root),'utf8');
    assert.match(symbolic,/viewBox="0 0 16 16"/);
    assert.match(symbolic,/koe-wave/);
});

test('all AI companions use lossless packaged sheets and can still load PNG checkouts', async () => {
    const {companionSheet} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceCompanions.js');
    for (const packaged of [false, true]) {
        const directory = {
            get_child: name => ({name, query_exists: () => name.endsWith(packaged ? '.webp' : '.png')}),
        };
        for (const id of cast.slice(1)) {
            for (const suffix of ['', '-actions']) {
                const file = companionSheet(directory, id, suffix);
                assert.equal(file.name, id + suffix + (packaged ? '.webp' : '.png'));
            }
        }
        assert.equal(companionSheet(directory, 'cat').name, 'koe.png');
    }
});
