const API_URL = "https://api.github.com/repos/vinay-winai/DataBeam/releases/latest";
const ANDROID_RELEASES_URL = "https://github.com/vinay-winai/DataBeam/releases";
const LATEST_DOWNLOAD_BASE = "https://github.com/vinay-winai/DataBeam/releases/latest/download";
const FALLBACK_LATEST_RELEASE = {
    tag_name: null,
    html_url: "https://github.com/vinay-winai/DataBeam/releases/latest",
    assets: [
        { name: "DataBeam_android-arm64.apk", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam_android-arm64.apk` },
        { name: "databeam_windows-x64.exe", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_windows-x64.exe` },
        { name: "databeam_macos-universal.dmg", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_macos-universal.dmg` },
        { name: "databeam_macos-aarch64.dmg", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_macos-aarch64.dmg` },
        { name: "DataBeam-x86_64.AppImage", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam-x86_64.AppImage` },
        { name: "DataBeam-aarch64.AppImage", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam-aarch64.AppImage` },
    ],
};

function safeGithubUrl(value) {
    if (typeof value !== "string" || !value) return null;
    try {
        const parsed = new URL(value);
        if (parsed.protocol === "https:" && parsed.hostname === "github.com") {
            return parsed.href;
        }
    } catch (_) { /* Reject malformed URLs from API responses. */ }
    return null;
}

function androidApkUrl() {
    const asset = gReleaseData?.assets?.find(item => item.name.toLowerCase() === "databeam_android-arm64.apk");
    return safeGithubUrl(asset?.browser_download_url)
        || `${LATEST_DOWNLOAD_BASE}/DataBeam_android-arm64.apk`;
}

function showAndroidDownload() {
    const button = document.getElementById("download-btn");
    const apk = androidApkUrl();
    const url = apk || ANDROID_RELEASES_URL;
    button.href = url;
    button.querySelector(".btn-text").textContent = apk ? "Download Android APK" : "View Android downloads";
    document.getElementById("download-status").textContent = "Android 8.0+ · ARM64";
    const badge = document.getElementById("version-badge");
    if (badge) badge.textContent = gReleaseData?.tag_name || "Latest Release";
    const secondary = document.getElementById("secondary-download");
    if (secondary) { secondary.style.display = "block"; secondary.textContent = "Native Android app. Download the APK to install."; }
    gAutoDownloadUrl = url;
}

let gReleaseData = null;
let gUserOS = "unknown";
let gUserArch = null;
let gAutoDownloadUrl = null;

async function fetchLatestRelease() {
    try {
        const response = await fetch(API_URL);
        if (!response.ok) throw new Error(`Failed to fetch GitHub API (${response.status})`);
        const data = await response.json();
        gReleaseData = data;

        // Update version badge if exists
        const badge = document.getElementById("version-badge");
        if (badge && data.tag_name) {
            badge.textContent = `${data.tag_name} Now Available`;
        }

        updateDownloadLinks();
    } catch (error) {
        console.warn("Using direct latest-release download links:", error);
        gReleaseData = FALLBACK_LATEST_RELEASE;
        const badge = document.getElementById("version-badge");
        if (badge) {
            badge.textContent = "Latest Release";
        }
        updateDownloadLinks();
    }
}

function detectOS() {
    const userAgent = window.navigator.userAgent.toLowerCase();
    if (userAgent.includes("android") || window.navigator.userAgentData?.platform === "Android") {
        return "android";
    } else if (userAgent.includes("win")) {
        return "windows";
    } else if (userAgent.includes("mac")) {
        return "mac";
    } else if (userAgent.includes("linux") || userAgent.includes("x11")) {
        return "linux";
    }
    return "unknown";
}

function detectUserAgentArch(userAgent) {
    if (/\b(aarch64|arm64)\b/i.test(userAgent)) return "arm64";
    // Chromium freezes Linux's UA/platform to x86_64 even on other CPUs.
    // Use its architecture hints instead; a denied hint needs a manual choice.
    if (/(Chrome|Chromium|Edg|OPR)\//i.test(userAgent)) return null;
    if (/\b(x86_64|amd64|x64)\b/i.test(userAgent)) return "x64";
    return null;
}

function detectHintArch(cpu) {
    if (cpu.bitness !== "64") return null;
    const architecture = (cpu.architecture || "").toLowerCase();
    if (["arm", "arm64", "aarch64"].includes(architecture)) return "arm64";
    if (["x86", "x86_64", "amd64", "x64"].includes(architecture)) return "x64";
    return null;
}

async function setupOSLinks() {
    gUserOS = detectOS();
    gUserArch = detectUserAgentArch(window.navigator.userAgent);
    
    // Set fallback GitHub page link if JS fails or API fails
    const mainBtn = document.getElementById("download-btn");
    mainBtn.href = "https://github.com/vinay-winai/DataBeam/releases/latest";
    if (gUserOS === "android") showAndroidDownload();
    // Some browsers hide the CPU in the user agent. Use client hints when
    // available; explicit architecture links remain available in all browsers.
    if (["linux", "android"].includes(gUserOS) && window.navigator.userAgentData?.getHighEntropyValues) {
        try {
            const cpu = await window.navigator.userAgentData.getHighEntropyValues(["architecture", "bitness"]);
            gUserArch = detectHintArch(cpu);
        } catch (_) { /* Keep only a usable, explicit user-agent architecture. */ }
    }
    updateDownloadLinks();
}

function updateDownloadLinks() {
    document.getElementById("link-android").href = androidApkUrl() || ANDROID_RELEASES_URL;
    if (gUserOS === "android") showAndroidDownload();
    if (!gReleaseData || !gReleaseData.assets) return;

    let windowsAsset = null;
    let macUnivAsset = null;
    let macAarchAsset = null;
    const linuxAssets = { x64: null, arm64: null };

    gReleaseData.assets.forEach(asset => {
        const name = asset.name.toLowerCase();
        const safeUrl = safeGithubUrl(asset.browser_download_url);
        if (!safeUrl) return;
        // Matching rules for DataBeam binaries
        if (name.endsWith(".exe")) {
            if (!windowsAsset || name === "databeam_windows-x64.exe") windowsAsset = safeUrl;
        } else if (name.includes("macos-universal")) {
            if (!macUnivAsset || name === "databeam_macos-universal.dmg") macUnivAsset = safeUrl;
        } else if (name.includes("macos-aarch64")) {
            if (!macAarchAsset || name === "databeam_macos-aarch64.dmg") macAarchAsset = safeUrl;
        } else if (name.includes("mac") || name.includes("darwin")) {
            if (!macUnivAsset) macUnivAsset = safeUrl;
        } else {
            const arch = name.includes("aarch64") || name.includes("arm64")
                ? "arm64"
                : name.includes("x86_64") || name.includes("x64")
                    ? "x64"
                    : null;
            if (arch && name.endsWith(".appimage")) {
                const preferred = arch === "arm64" ? "databeam-aarch64.appimage" : "databeam-x86_64.appimage";
                const legacy = `databeam_linux-${arch}.appimage`;
                if (!linuxAssets[arch] || name === preferred || (name === legacy && !linuxAssets[arch].toLowerCase().endsWith(`/${preferred}`))) {
                    linuxAssets[arch] = safeUrl;
                }
            }
        }
    });

    // If an asset wasn't found, fallback to the main release page
    const releaseUrl = safeGithubUrl(gReleaseData.html_url) || FALLBACK_LATEST_RELEASE.html_url;

    document.getElementById("link-windows").href = windowsAsset || releaseUrl;
    document.getElementById("link-mac").href = macUnivAsset || macAarchAsset || releaseUrl;
    document.getElementById("link-linux").href = linuxAssets.x64 || releaseUrl;
    document.getElementById("link-linux-arm64").href = linuxAssets.arm64 || releaseUrl;
    if (gUserOS === "android") return;
    const linuxAppAsset = linuxAssets[gUserArch];

    const mainBtn = document.getElementById("download-btn");
    const statusText = document.getElementById("download-status");
    const btnText = mainBtn.querySelector(".btn-text");

    let autoUrl = null;
    const versionPrefix = gReleaseData.tag_name ? `Latest Release: ${gReleaseData.tag_name}` : "Latest Release";
    const secStatus = document.getElementById("secondary-download");
    if (secStatus) {
        secStatus.style.display = "none";
        secStatus.innerHTML = "";
    }

    if (gUserOS === "windows" && windowsAsset) {
        autoUrl = windowsAsset;
        statusText.textContent = `${versionPrefix} (Windows)`;
        btnText.textContent = "Download for Windows";
    } else if (gUserOS === "mac" && (macUnivAsset || macAarchAsset)) {
        autoUrl = macUnivAsset || macAarchAsset;
        statusText.textContent = macUnivAsset
            ? `${versionPrefix} (macOS Universal)`
            : `${versionPrefix} (macOS Apple Silicon)`;
        btnText.textContent = "Download for macOS";
        if (secStatus && macAarchAsset) {
            secStatus.style.display = "block";
            secStatus.textContent = "On Apple Silicon? ";
            const aarchLink = document.createElement("a");
            aarchLink.href = macAarchAsset;
            aarchLink.style.color = "#ff8c00";
            aarchLink.style.textDecoration = "underline";
            aarchLink.textContent = "Get aarch64 build for smaller app size";
            secStatus.appendChild(aarchLink);
        }
    } else if (gUserOS === "linux") {
        if (linuxAppAsset) {
            autoUrl = linuxAppAsset;
            const archLabel = gUserArch === "arm64" ? "AArch64" : "x64";
            statusText.textContent = `${versionPrefix} (Linux ${archLabel})`;
            btnText.textContent = `Download Linux ${archLabel} AppImage`;
        } else if (!gUserArch) {
            autoUrl = "#platform-downloads";
            statusText.textContent = "Choose your Linux architecture below.";
            btnText.textContent = "Choose Linux architecture";
        } else {
            autoUrl = releaseUrl;
            statusText.textContent = `${versionPrefix} (Linux)`;
            btnText.textContent = "View Linux downloads";
        }
    } else {
        autoUrl = releaseUrl; // fallback
        statusText.textContent = `${versionPrefix} (Cross-Platform)`;
        btnText.textContent = "View Latest Release";
    }

    mainBtn.href = autoUrl;
    gAutoDownloadUrl = autoUrl;
}

// Initialize
document.addEventListener("DOMContentLoaded", () => {
    setupOSLinks();
    fetchLatestRelease();
});
