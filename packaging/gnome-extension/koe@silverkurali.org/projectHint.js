// Asked once at voice start. Discard the title in Shell, including any
// directories. In ambiguous windows, let the user pin a workspace manually.
const codeEditors = new Map([
    ['code', 'visual studio code'], ['com.visualstudio.code', 'visual studio code'],
    ['code-insiders', 'visual studio code - insiders'],
    ['code-oss', 'code - oss'], ['vscodium', 'vscodium'], ['com.vscodium.codium', 'vscodium'],
    ['cursor', 'cursor'], ['antigravity', 'antigravity'], ['windsurf', 'windsurf'],
]);
const otherEditors = /^(?:dev\.zed\.zed|zed|jetbrains-(?:idea(?:-ce)?|goland|rustrover|pycharm(?:-ce)?|webstorm|clion|rider|phpstorm))$/;
const sourceFile = /\.(?:rs|go|[jt]sx?|[cm][jt]s|py|java|kts?|swift|vue|rb|cpp|cc|c|cs|h|hpp|zig|dart|php|svelte|ex|scala)$/i;
const documentFile = /\.(?:md|txt|jsonc?|toml|ya?ml|lock|env|code-workspace)$/i;
// Keep credential checks aligned with ata-core's project vocabulary filter.
const credentialPrefix = /(?:^|[^a-z0-9])(?:gh[pousr]_|(?:sk|pk)[_-]|glpat-|xox[baprs]-|AKIA|ASIA[A-Z0-9]{16}|bearer)/i;
const credentialName = /(?:^|[^a-z0-9])(?:(?:(?:access|auth|refresh)[_-]?)?token|(?:api|access)[_-]?key)(?:[._-]|$)/i;
const safeLabel = word => /^[\p{L}][\p{L}\p{N}_.-]{0,47}$/u.test(word) &&
    !word.includes('..') && !credentialPrefix.test(word) && !credentialName.test(word) &&
    !/(?:github_pat_|password|secret|^private|[0-9]{6}|[A-Za-z0-9]{28}|密码|口令|密钥|验证码)/i.test(word);

export function projectHint(app, title) {
    const none = ['', ''];
    if (!app || !title || title.length > 512 ||
        /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(title) || title.includes('://'))
        return none;
    const id = app.toLowerCase();
    const suffix = codeEditors.get(id);
    let project, file;
    if (suffix) {
        const end = title.length - suffix.length;
        if (end <= 3 || title.slice(end).toLowerCase() !== suffix ||
            !/^ [-–—] $/.test(title.slice(end - 3, end)))
            return none;
        const parts = title.slice(0, end - 3).split(/ [-–—] /);
        if (parts.length !== 2)
            return none;
        [file, project] = parts;
        project = project.replace(/(?: \((?:Workspace|工作区)\)| ?（工作区）)$/i, '');
    } else if (otherEditors.test(id)) {
        const parts = title.split(/ [–—-] /);
        if (parts.length !== 2)
            return none;
        [project, file] = parts;
    } else {
        return none;
    }
    if (!safeLabel(project) || sourceFile.test(project) || documentFile.test(project))
        return none;

    const base = file.split('/').pop().replace(/^[●•* ]+| ?\*$/g, '');
    const stem = base.replace(sourceFile, '');
    // Without a known editor suffix, require a source file in the second slot.
    if (!base || (!suffix && base === stem))
        return none;
    return [project, base !== stem && safeLabel(stem) ? stem : ''];
}
