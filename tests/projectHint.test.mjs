import {test} from 'node:test';
import assert from 'node:assert/strict';
import {projectHint} from '../packaging/gnome-extension/koe@silverkurali.org/projectHint.js';

test('editor workspace and module are short labels, not raw titles', () => {
    for (const [app, title, name, module] of [
        ['Code', '● parseToken.rs - KoeLab - Visual Studio Code', 'KoeLab', 'parseToken'],
        ['com.visualstudio.code', 'src/components/Avatar.tsx — 猫猫工具 — Visual Studio Code', '猫猫工具', 'Avatar'],
        ['Cursor', 'test.py - proj-two - Cursor', 'proj-two', 'test'],
        ['Antigravity', 'Untitled-2 - Koe - Antigravity', 'Koe', ''],
        ['dev.zed.Zed', 'Probe — editor.js', 'Probe', 'editor'],
        ['jetbrains-idea', 'KoeSuite – Controller.kt', 'KoeSuite', 'Controller'],
        ['Code', '.env - Sample.project - Visual Studio Code', 'Sample.project', ''],
        ['Code', 'notes.txt - web (Workspace) - Visual Studio Code', 'web', ''],
    ])
        assert.deepEqual(projectHint(app, title), [name, module], title);
});

test('localized workspaces and modified source files keep the editor-specific order', () => {
    for (const [app, title, name, module] of [
        ['Code', '● 首页.tsx - 猫猫工具 (工作区) - Visual Studio Code', '猫猫工具', '首页'],
        ['Code', 'projectHint.mjs - 猫猫工具（工作区） - Visual Studio Code', '猫猫工具', 'projectHint'],
        ['Code-Insiders', '• Ui.vue - Cat - Visual Studio Code - Insiders', 'Cat', 'Ui'],
        ['jetbrains-idea-ce', '猫猫工具 – src/首页.kt*', '猫猫工具', '首页'],
        ['jetbrains-idea', 'KoeLab – Setup.kts', 'KoeLab', 'Setup'],
        ['jetbrains-clion', 'KoeLab – Project.hpp', 'KoeLab', 'Project'],
        ['jetbrains-pycharm', 'KoeLab — main.py *', 'KoeLab', 'main'],
        ['jetbrains-rustrover', 'KoeLab – *src/parseToken.rs', 'KoeLab', 'parseToken'],
    ])
        assert.deepEqual(projectHint(app, title), [name, module], title);
});

test('same-named projects expose no distinguishing path or previous window state', () => {
    for (const path of ['/home/alice/work', '/srv/private/team', '~/个人资料']) {
        const title = `${path}/Koe/src/Module.rs - Koe - Visual Studio Code`;
        assert.deepEqual(projectHint('Code', title), ['Koe', 'Module']);
        assert.deepEqual(projectHint('Browser', title), ['', '']);
        assert.deepEqual(projectHint('Code', 'Module.rs - Visual Studio Code'), ['', '']);
    }
});

test('a filename in the project slot or a malformed title is ambiguous', () => {
    for (const [app, title] of [
        ['Code', 'Koe - Controller.kt - Visual Studio Code'],
        ['Code', 'main.rs - tests.ts - Visual Studio Code'],
        ['Code', 'main.rs - package.json - Visual Studio Code'],
        ['Code', 'main.js - helper.cjs - Visual Studio Code'],
        ['Code', '● - Koe - Visual Studio Code'],
        ['Code', 'https://example.org/PrivateValue.rs - Koe - Visual Studio Code'],
        ['Code', 'part\u2028/src/Module.rs - Koe - Visual Studio Code'],
        ['jetbrains-idea', 'Main.java – Helper.java'],
        ['jetbrains-idea', 'Main.java – Demo'],
        ['jetbrains-idea', 'Demo [~/work/Demo] – Main.java'],
        ['jetbrains-idea', 'Demo – \u202e/src/Module.kt'],
        ['jetbrains-idea', 'Demo – \u0000/src/Module.kt'],
    ])
        assert.deepEqual(projectHint(app, title), ['', ''], title);
});

test('credential-like labels are withheld in both project and filename slots', () => {
    for (const label of [
        'access_token_Example', 'api_key_Example', 'glpat-Example', 'xoxb-Example',
        'dev.ghp_Example', 'dev.sk_test_Example', 'token_Example', '密钥文件',
        '测试ghp_Example', '测试sk_test_Example', '临时accessKey_Example',
    ]) {
        assert.deepEqual(projectHint('Code', `main.rs - ${label} - Visual Studio Code`), ['', ''], label);
        assert.deepEqual(projectHint('jetbrains-idea', `Demo – src/${label}.kt`), ['Demo', ''], label);
    }
});

test('other apps, single files, ambiguous workspaces and private labels fall back to no project', () => {
    for (const [app, title] of [
        ['firefox', 'file.rs - Secret - Visual Studio Code'],
        ['code', 'file.rs - Visual Studio Code'],
        ['Code', '/home/silver/work/beta - Visual Studio Code'],
        ['Code', 'file.rs - /home/silver/Documents - Visual Studio Code'],
        ['code', 'log - Project - Extra - Visual Studio Code'],
        ['code', 'log - Secret - mail@example.org'],
        ['code', 'file - ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa - Visual Studio Code'],
        ['code', 'file - 1234567890 - Visual Studio Code'],
        ['code', 'file - sk_test - Visual Studio Code'],
        ['code', 'file - build123456 - Visual Studio Code'],
        ['code', 'file - bearer_local - Visual Studio Code'],
        ['code', 'file - 密钥文件 - Visual Studio Code'],
        ['code', 'file - nested..path - Visual Studio Code'],
        ['code', 'file - .ssh - Visual Studio Code'],
        ['chromium', 'photos - 项目管理 - Cursor'],
        ['app-code', 'read.md - koe - Visual Studio Code'],
        ['dev.zed.Zed', 'Welcome'],
        ['jetbrains-idea', null], [null, 'foo'],
    ])
        assert.deepEqual(projectHint(app, title), ['', ''], title);
});
