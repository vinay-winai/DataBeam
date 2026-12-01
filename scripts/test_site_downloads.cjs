const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const source = fs.readFileSync(require('node:path').join(__dirname, '../docs/script.js'), 'utf8');
function page(os, release) {
    const elements = new Map();
    const element = id => {
        if (!elements.has(id)) elements.set(id, {style: {}, href: '', textContent: '', innerHTML: '', querySelector: () => element('button-label')});
        return elements.get(id);
    };
    const context = vm.createContext({console, document: {getElementById: element, addEventListener() {}}, window: {navigator: {userAgent: os}}, fetch: async () => {throw Error('offline');}});
    vm.runInContext(source, context);
    vm.runInContext(`gUserOS=${JSON.stringify(os)};gReleaseData=${JSON.stringify(release)};updateDownloadLinks();`, context);
    return {element, context};
}
const release = {tag_name: 'v0.9.5', html_url: 'https://example.test/releases', assets: [
    {name: 'DataBeam_android-arm64.apk', browser_download_url: 'https://example.test/android.apk'},
    {name: 'DataBeam_windows-x64.exe', browser_download_url: 'https://example.test/windows'},
    {name: 'DataBeam_linux-arm64.AppImage', browser_download_url: 'https://example.test/linux-arm64'},
]};
test('Android downloads its native APK instead of a Linux AppImage', () => {
    const p = page('android', release);
    assert.equal(p.element('download-btn').href, 'https://example.test/android.apk');
    assert.equal(p.element('button-label').textContent, 'Download Android APK');
    assert.equal(p.element('link-linux-arm64').href, 'https://example.test/linux-arm64');
});
test('Android and desktop downloads fall back to latest direct URLs when API fails', async () => {
    const androidPage = page('android', null);
    await vm.runInContext('fetchLatestRelease()', androidPage.context);
    assert.match(androidPage.element('download-btn').href, /releases\/latest\/download\/DataBeam_android-arm64\.apk$/);
    assert.match(androidPage.element('download-status').textContent, /Android 8\.0\+/);

    const windowsPage = page('windows', null);
    await vm.runInContext('fetchLatestRelease()', windowsPage.context);
    assert.match(windowsPage.element('download-btn').href, /releases\/latest\/download\/databeam_windows-x64\.exe$/);
    assert.equal(windowsPage.element('button-label').textContent, 'Download for Windows');
    assert.equal(windowsPage.element('download-status').textContent, 'Latest Release (Windows)');
    assert.match(windowsPage.element('link-linux').href, /releases\/latest\/download\/databeam_linux-x64\.AppImage$/);
    assert.match(windowsPage.element('link-linux-arm64').href, /releases\/latest\/download\/databeam_linux-arm64\.AppImage$/);
});
test('Windows continues to use the stable desktop asset', () => {
    const p = page('windows', release);
    assert.equal(p.element('download-btn').href, 'https://example.test/windows');
    assert.equal(p.element('button-label').textContent, 'Download for Windows');
});
test('Linux links match AppImage filenames without linux prefix', () => {
    const clean = {tag_name: 'v0.9.8', html_url: 'https://example.test/releases', assets: [
        {name: 'DataBeam-x86_64.AppImage', browser_download_url: 'https://example.test/x86_64'},
        {name: 'DataBeam-aarch64.AppImage', browser_download_url: 'https://example.test/aarch64'},
    ]};
    const p = page('linux', clean);
    assert.equal(p.element('link-linux').href, 'https://example.test/x86_64');
    assert.equal(p.element('link-linux-arm64').href, 'https://example.test/aarch64');
});
