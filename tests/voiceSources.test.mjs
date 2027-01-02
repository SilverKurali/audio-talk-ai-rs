import test from 'node:test';
import assert from 'node:assert/strict';

import {compose} from '../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js';
import {
    outputDraft, sourceSlots, captureSources, canPasteSelection, slotMenu,
} from '../packaging/gnome-extension/koe@silverkurali.org/voiceSources.js';

const code = '  fn 示例() {\r\n\t// 猫猫，叼过来\r\n}  ';
const draft = {parts: ['检查并发问题。\n', ''], commands: ['猫猫带上这段'], sources: ['selection']};
const plain = {parts: ['路径', '。'], commands: ['插入刚才那条']};
const mixed = {
    parts: ['代码', '，文件', '。'],
    commands: ['插入选中内容', '猫猫，叼过来'],
    sources: ['selection', 'clipboard'],
};
const bytes = text => new TextEncoder().encode(text);
function bridge(options = {}) {
    return {
        calls: [], clipSerial: 1, clipChangedUs: 5, primarySerial: 2, primaryChangedUs: 8,
        getClipboardFormats(source) {
            this.calls.push(['formats', source]);
            return ['text/plain', 'text/plain;charset=utf-8'];
        },
        async readClipboard(mime, source) {
            this.calls.push([mime, source]);
            return bytes(source === 'selection' ? code : '/tmp/a.md');
        },
        ...options,
    };
}

test('private MIME markers protect every offered representation before any reads', async () => {
    for (const marker of ['application/x-KEEPASSXC', 'org.nspasteboard.ConcealedType',
        'application/x-sensitive', 'application/X-Secret', 'x-kde-passwordManagerHint']) {
        const b = bridge({
            getClipboardFormats: () => ['text/plain', marker],
            readClipboard() { assert.fail('should not read any bytes'); },
        });
        const model = await captureSources(mixed, b, ['old'], 10);
        assert.deepEqual(model.values, [null, null]);
        assert.deepEqual(model.reasons, ['已跳过受保护内容', '已跳过受保护内容']);
        assert.equal(canPasteSelection({}, {}, false, ['image/png', marker]), false);
    }
});

test('a selection-only draft reads only PRIMARY, retains code and never offers clipboard history', async () => {
    const b = bridge();
    const model = await captureSources(draft, b, ['old'], 10);
    assert.deepEqual(b.calls, [['formats', 'selection'], ['text/plain;charset=utf-8', 'selection']]);
    assert.deepEqual(model.values, [code]);
    assert.deepEqual(model.items, []);
    assert.deepEqual(slotMenu(draft, model, 0), [code, '猫猫带上这段']);
    assert.equal(compose(draft, model.values), '检查并发问题。\n' + code);
});

test('ordinary clipboard requests never read PRIMARY and legacy drafts stay valid', async () => {
    const b = bridge();
    assert.deepEqual(sourceSlots(plain), ['clipboard']);
    for (const sources of [null, 'selection', [], ['other'], ['clipboard', 'selection']])
        assert.throws(() => sourceSlots({...plain, sources}));
    const model = await captureSources(plain, b, ['old'], 10);
    assert.deepEqual(b.calls, [['formats', 'clipboard'], ['text/plain;charset=utf-8', 'clipboard']]);
    assert.deepEqual(model.values, ['/tmp/a.md']);
    assert.deepEqual(slotMenu(plain, model, 0), ['/tmp/a.md', 'old', '插入刚才那条']);
});

test('mixed slots keep their own menus and independent change times', async () => {
    const b = bridge();
    const model = await captureSources(mixed, b, ['old'], 10);
    assert.deepEqual(model.values, [code, '/tmp/a.md']);
    assert.deepEqual(slotMenu(mixed, model, 0), [code, '插入选中内容']);
    assert.deepEqual(slotMenu(mixed, model, 1), ['/tmp/a.md', 'old', '猫猫，叼过来']);
    assert.equal(compose(mixed, model.values), '代码' + code + '，文件 /tmp/a.md。');
    const staleClip = await captureSources(mixed, bridge({clipChangedUs: 20}), ['old'], 10);
    assert.deepEqual(staleClip.values, [code, null]);
    const stale = bridge({primaryChangedUs: 20});
    const staleSelection = await captureSources(mixed, stale, ['old'], 10);
    assert.deepEqual(staleSelection.values, [null, '/tmp/a.md']);
    assert.match(staleSelection.reasons[0], /选区.*更改/);
    assert.deepEqual(stale.calls.map(item => item[1]), ['clipboard', 'clipboard']);
    assert.deepEqual(slotMenu(mixed, staleSelection, 0), ['插入选中内容']);
});

test('changed owner while awaiting the other source invalidates only that source', async () => {
    const b = bridge({
        async readClipboard(_mime, source) {
            if (source === 'selection') return bytes(code);
            await Promise.resolve();
            this.primarySerial++;
            return bytes('/tmp/a.md');
        },
    });
    assert.deepEqual((await captureSources(mixed, b, [], 10)).values, [null, '/tmp/a.md']);
});

test('empty, binary, sensitive, failed or oversized selections never substitute old text', async () => {
    for (const formats of [[], ['image/png'], ['text/uri-list', 'text/plain'], ['passwordManagerHint', 'text/plain']]) {
        const b = bridge({getClipboardFormats: () => formats});
        const model = await captureSources(draft, b, ['fallback'], 10);
        assert.deepEqual(model.values, [null]);
        assert.ok(model.reasons[0]);
        assert.deepEqual(b.calls, []);
    }
    for (const content of [bytes(' '), bytes('token=do-not-paste'), bytes('a\0b'),
        bytes('x'.repeat(1048577)), new Uint8Array([255]), null]) {
        const b = bridge({readClipboard() { if (!content) throw new Error(); return content; }});
        const model = await captureSources(draft, b, ['fallback'], 10);
        assert.deepEqual(model.values, [null]);
        assert.ok(model.reasons[0]);
        assert.deepEqual(slotMenu(draft, model, 0), ['猫猫带上这段']);
    }
});

test('selection handoff requires a different focused window, restorable offer and safe destination', () => {
    const source = {}, other = {};
    assert.ok(canPasteSelection(source, other, false, ['text/plain']));
    assert.ok(!canPasteSelection(source, source, false, []));
    assert.ok(!canPasteSelection(source, null, false, []));
    assert.ok(!canPasteSelection(null, other, false, []));
    assert.ok(!canPasteSelection(source, other, true, []));
    assert.ok(!canPasteSelection(source, other, false, ['application/octet-stream']));
});

test('a standalone custom trigger pastes the exact source without its ASR period', async () => {
    for (const value of [code, '/tmp/下载/50% + #.md', 'https://example.test/a?q=C%2B%2B', '结尾有句号。']) {
        const only = {parts: ['', '。'], commands: ['小鲸鱼，叼过来']};
        const model = await captureSources(only, bridge({readClipboard: async () => bytes(value)}), [], 10);
        assert.equal(compose(outputDraft(only, model), model.values), value);
        assert.deepEqual(only.parts, ['', '。']);
        model.values[0] = only.commands[0];
        assert.equal(compose(outputDraft(only, model), model.values), '小鲸鱼，叼过来。');
    }
    const model = await captureSources(plain, bridge(), [], 10);
    assert.equal(compose(outputDraft(plain, model), model.values), '路径 /tmp/a.md。');
});
