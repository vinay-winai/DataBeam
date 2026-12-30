use crate::*;
use eframe::egui;
use egui::Color32;
use qrcode::types::Color as QrModuleColor;
use qrcode::QrCode;
use std::path::PathBuf;

pub(crate) fn format_mm_ss(secs: f64) -> String {
    let total = secs as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

pub(crate) fn encode_uri_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn looks_like_link(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    [
        "getcroc.com/",
        "getcroc.com?",
        "www.getcroc.com/",
        "www.getcroc.com?",
        "crocapp.dev/",
        "crocapp.dev?",
        "www.crocapp.dev/",
        "www.crocapp.dev?",
        "app.dashbeam.net/",
        "app.dashbeam.net?",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn valid_sendme_ticket(candidate: &str) -> bool {
    candidate.starts_with("blob")
        && candidate.len() > 20
        && candidate
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

struct LinkParts<'a> {
    scheme_lower: String,
    host_lower: String,
    raw_authority: &'a str,
    raw_path: &'a str,
    raw_query: Option<&'a str>,
    raw_frag: Option<&'a str>,
}

fn parse_http_host(raw_authority: &str) -> Option<String> {
    if raw_authority.is_empty()
        || raw_authority
            .chars()
            .any(|c| c == '@' || c == '\\' || c.is_ascii_whitespace())
    {
        return None;
    }
    let (host, port) = if let Some(rest) = raw_authority.strip_prefix('[') {
        let (h, after) = rest.split_once(']')?;
        if h.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let p = after.strip_prefix(':');
        if !after.is_empty() && p.is_none() {
            return None;
        }
        (h, p)
    } else if let Some((h, p)) = raw_authority.split_once(':') {
        (h, Some(p))
    } else {
        (raw_authority, None)
    };
    if let Some(p) = port {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if p.parse::<u16>().ok().filter(|n| *n > 0).is_none() {
            return None;
        }
    }
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn split_link_parts(raw: &str) -> Option<LinkParts<'_>> {
    let trimmed = raw.trim();
    if !looks_like_link(trimmed) {
        return None;
    }
    let (scheme_lower, rest) = if let Some((s, r)) = trimmed.split_once("://") {
        (s.to_ascii_lowercase(), r)
    } else {
        ("https".to_string(), trimmed)
    };
    let (before_frag, raw_frag) = match rest.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (rest, None),
    };
    let (authority_and_path, raw_query) = match before_frag.split_once('?') {
        Some((ap, q)) => (ap, Some(q)),
        None => (before_frag, None),
    };
    let (raw_authority, raw_path) = match authority_and_path.split_once('/') {
        Some((a, p)) => (a, p),
        None => (authority_and_path, ""),
    };
    let host_lower = match scheme_lower.as_str() {
        "https" | "http" => parse_http_host(raw_authority).unwrap_or_default(),
        _ => raw_authority
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase(),
    };
    Some(LinkParts {
        scheme_lower,
        host_lower,
        raw_authority,
        raw_path,
        raw_query,
        raw_frag,
    })
}

fn is_web_croc_host(host_lower: &str) -> bool {
    matches!(
        host_lower,
        "getcroc.com" | "www.getcroc.com" | "crocapp.dev" | "www.crocapp.dev"
    )
}

pub(crate) fn unsupported_croc_link_feature(raw: &str) -> Option<String> {
    let parts = split_link_parts(raw)?;
    let is_croc_link = match parts.scheme_lower.as_str() {
        "https" | "http" => is_web_croc_host(&parts.host_lower),
        "crocapp" | "croc" => true,
        _ => false,
    };
    if !is_croc_link {
        return None;
    }
    let query = parts.raw_query?;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let key = decode_uri_query_component(k.trim());
        if key.eq_ignore_ascii_case("pake") {
            let val_lower = decode_uri_query_component(v.trim())
                .trim()
                .to_ascii_lowercase();
            if !val_lower.is_empty()
                && val_lower != "auto"
                && val_lower != "spake2"
                && val_lower != "pq"
            {
                return Some(format!("Croc transfer feature pake={val_lower} is not yet supported."));
            }
        }
    }
    None
}

pub(crate) fn decode_uri_query_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedCrocReceiveInput {
    pub(crate) code: String,
    pub(crate) relay: Option<String>,
    pub(crate) peer_vpn: bool,
    pub(crate) pake_mode: Option<String>,
    pub(crate) browser_link: bool,
}

pub(crate) fn browser_public_relay_override(raw: &str) -> Option<String> {
    let parsed = parse_croc_receive_input(raw);
    if !parsed.browser_link {
        return None;
    }
    let relay = parsed.relay?;
    croc_relays::is_known_public_croc_relay(&relay).then_some(relay)
}

pub(crate) fn parse_croc_receive_input(raw: &str) -> ParsedCrocReceiveInput {
    let trimmed = raw.trim();
    let plain = || ParsedCrocReceiveInput {
        code: trimmed.to_string(),
        relay: None,
        peer_vpn: false,
        pake_mode: None,
        browser_link: false,
    };
    let Some(parts) = split_link_parts(trimmed) else {
        return plain();
    };

    let mut code = None;
    let mut relay = None;
    let mut peer_vpn = false;
    let mut pake_mode = None;
    if let Some(query) = parts.raw_query {
        for pair in query.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = decode_uri_query_component(v.trim());
            if key.eq_ignore_ascii_case("code") && !val.trim().is_empty() {
                code = Some(val.trim().to_string());
            } else if key.eq_ignore_ascii_case("relay") && !val.trim().is_empty() {
                relay = croc_relays::validate_custom_relay_endpoint(val.trim()).ok();
            } else if key.eq_ignore_ascii_case("vpn") {
                let vlower = val.trim().to_ascii_lowercase();
                peer_vpn = vlower == "1" || vlower == "true";
            } else if key.eq_ignore_ascii_case("pake") {
                let vlower = val.trim().to_ascii_lowercase();
                pake_mode = matches!(vlower.as_str(), "pq" | "spake2").then_some(vlower);
            }
        }
    }

    let frag = parts
        .raw_frag
        .filter(|f| !f.is_empty())
        .map(decode_uri_query_component);
    let mut browser_link = false;
    let extracted_code = match parts.scheme_lower.as_str() {
        "https" | "http" => {
            if !is_web_croc_host(&parts.host_lower) {
                return plain();
            }
            browser_link = matches!(parts.host_lower.as_str(), "getcroc.com" | "www.getcroc.com");
            let valid_path = matches!(parts.raw_path, "" | "r" | "r/");
            code.or_else(|| frag.filter(|_| valid_path))
        }
        "crocapp" => {
            let target = parts.raw_authority.to_ascii_lowercase();
            let valid_host = matches!(target.as_str(), "" | "receive" | "r");
            let valid_path = matches!(parts.raw_path, "" | "r" | "r/" | "receive" | "receive/");
            code.or_else(|| frag.filter(|_| valid_host && valid_path))
                .or_else(|| {
                    (!parts.raw_authority.is_empty() && !valid_host && parts.raw_path.is_empty())
                        .then(|| decode_uri_query_component(parts.raw_authority))
                })
        }
        "croc" => {
            let target = parts.raw_authority.to_ascii_lowercase();
            code.or(frag).or_else(|| {
                (!parts.raw_authority.is_empty() && target != "receive" && parts.raw_path.is_empty())
                    .then(|| decode_uri_query_component(parts.raw_authority))
            })
        }
        _ => return plain(),
    };

    let Some(extracted_code) = extracted_code else {
        return plain();
    };
    let clean_code = extracted_code.trim();
    if clean_code.chars().count() < 7
        || clean_code.chars().any(|c| c == '\n' || c == '\r' || c == '\0')
    {
        return plain();
    }
    ParsedCrocReceiveInput {
        code: clean_code.to_string(),
        relay: if matches!(parts.scheme_lower.as_str(), "https" | "http") {
            relay
        } else {
            None
        },
        peer_vpn,
        pake_mode,
        browser_link,
    }
}

pub(crate) fn qr_payload_for_transfer(
    tool: SelectedTool,
    croc_browser_send: bool,
    code: &str,
    local_vpn: bool,
) -> String {
    if tool == SelectedTool::Croc && croc_browser_send {
        let pool = crate::croc_relays::current_pool();
        let relay = pool.primary_relay(code);
        let vpn_suffix = if local_vpn { "&vpn=1" } else { "" };
        format!(
            "https://getcroc.com/?code={}&relay={}{}",
            encode_uri_query_component(code),
            encode_uri_query_component(relay),
            vpn_suffix,
        )
    } else {
        code.to_string()
    }
}

// Shared by the desktop widget and interoperability fixtures. Include the QR
// quiet zone and rasterize whole pixels instead of anti-aliased vector modules.
pub(crate) fn desktop_qr_image_from_code(qr: &QrCode, module_pixels: usize) -> egui::ColorImage {
    let side = qr.width();
    let scale = module_pixels.max(1);
    let width = (side + 8) * scale;
    let mut image = egui::ColorImage::new([width, width], Color32::WHITE);
    let modules = qr.to_colors();
    for y in 0..side {
        for x in 0..side {
            if modules[y * side + x] == QrModuleColor::Dark {
                for py in (y + 4) * scale..(y + 5) * scale {
                    for px in (x + 4) * scale..(x + 5) * scale {
                        image.pixels[py * width + px] = Color32::BLACK;
                    }
                }
            }
        }
    }
    image
}

#[cfg(test)]
pub(crate) fn desktop_qr_image(code: &str, module_pixels: usize) -> Result<egui::ColorImage, qrcode::types::QrError> {
    let qr = QrCode::new(code.as_bytes())?;
    Ok(desktop_qr_image_from_code(&qr, module_pixels))
}

pub(crate) fn render_qr_blocks(ui: &mut egui::Ui, code: &str, max_side: f32) {
    let ppp = ui.ctx().pixels_per_point();
    let avail = max_side.min(ui.available_width());
    let scale_for = |qr_width: usize| -> usize {
        ((avail * ppp) / (qr_width + 8) as f32).floor().max(1.0) as usize
    };
    let id = ui.id().with("desktop-transfer-qr-texture");
    let cached = ui.ctx().data_mut(|d| {
        d.get_temp::<(String, usize, usize, egui::TextureHandle)>(id)
    });
    let texture = match cached {
        Some((old, qr_width, old_scale, texture))
            if old == code && old_scale == scale_for(qr_width) =>
        {
            texture
        }
        _ => {
            let Ok(qr) = QrCode::new(code.as_bytes()) else {
                ui.label("Unable to generate QR");
                return;
            };
            let qr_width = qr.width();
            let scale = scale_for(qr_width);
            let image = desktop_qr_image_from_code(&qr, scale);
            let texture = ui.ctx().load_texture(
                "DataBeam sharing QR",
                image,
                egui::TextureOptions::NEAREST,
            );
            ui.ctx().data_mut(|d| {
                d.insert_temp(id, (code.to_owned(), qr_width, scale, texture.clone()))
            });
            texture
        }
    };
    let size = texture.size_vec2() / ppp;
    ui.image((texture.id(), size));
}

pub(crate) enum RecentCodeAction {
    Pick(String),
    Clear,
}

pub(crate) fn show_recent_codes_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    selected_text: &str,
    codes: &[String],
    show_actions: bool,
) -> Option<RecentCodeAction> {
    if codes.is_empty() {
        return None;
    }
    let mut action = None;
    ui.add_space(3.0);
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .show_ui(ui, |ui| {
            for code in codes {
                if ui.selectable_label(false, truncate_middle(code, 34)).clicked() {
                    action = Some(RecentCodeAction::Pick(code.clone()));
                }
            }
        });
    if show_actions {
        ui.horizontal(|ui| {
            if ui.small_button("Overwrite with latest").clicked() {
                if let Some(latest) = codes.first() {
                    action = Some(RecentCodeAction::Pick(latest.clone()));
                }
            }
            if ui.small_button("Clear recent").clicked() {
                action = Some(RecentCodeAction::Clear);
            }
        });
    }
    action
}

pub(crate) fn is_masked_croc_code(code: &str) -> bool {
    let trimmed = code.trim();
    !trimmed.is_empty()
        && trimmed.contains('*')
        && !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
}

pub(crate) fn databeam_icon() -> egui::IconData {
    let png = include_bytes!("../assets/icons/icon-256.png");
    let image = image::load_from_memory(png)
        .expect("embedded app icon must decode")
        .into_rgba8();
    let (width, height) = image.dimensions();

    egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    }
}

pub(crate) fn parse_total_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    if let Some(idx) = lower.find("in total,") {
        let tail = line.get(idx + "in total,".len()..)?.trim();
        return parse_croc_header_size(tail);
    }
    None
}

/// Sizes in croc's session-summary lines ("Sending 4 files (60.1 MB)") come
/// from a base-1024 humanizer, unlike the progressbar frames (base-1000).
pub(crate) fn parse_croc_header_size(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let num = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let unit = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let value = num.parse::<f64>().ok()?;
    if value < 0.0 {
        return None;
    }
    let lower = unit.to_lowercase();
    let mult = if lower.ends_with("ib") {
        unit_multiplier(unit)
    } else {
        match lower.as_str() {
            "b" => 1.0,
            "kb" => 1024.0,
            "mb" => 1024.0 * 1024.0,
            "gb" => 1024f64.powi(3),
            "tb" => 1024f64.powi(4),
            "pb" => 1024f64.powi(5),
            _ => return None,
        }
    };
    Some((value * mult) as u64)
}

pub(crate) fn parse_stage_progress(line: &str) -> Option<f32> {
    let mut scan = line;
    while let Some(open) = scan.find('[') {
        let after_open = &scan[open + 1..];
        let Some(close_rel) = after_open.find(']') else {
            break;
        };
        let inside = after_open[..close_rel].trim();
        if let Some((left, right)) = inside.split_once('/') {
            let cur = left.trim().parse::<u32>();
            let total = right.trim().parse::<u32>();
            if let (Ok(cur), Ok(total)) = (cur, total) {
                if total > 0 && cur <= total && total <= 12 {
                    return Some(cur as f32 / total as f32);
                }
            }
        }
        scan = &after_open[close_rel + 1..];
    }
    None
}

pub(crate) fn parse_croc_file_counter_progress(line: &str) -> Option<(u64, u64)> {
    let mut tokens: Vec<&str> = line.split_whitespace().collect();
    let token = tokens.pop()?;
    let clean =
        token.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']' || c == ',');
    let (done_s, total_s) = clean.split_once('/')?;
    if !done_s.chars().all(|c| c.is_ascii_digit()) || !total_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let done = done_s.parse::<u64>().ok()?;
    let total = total_s.parse::<u64>().ok()?;
    if total == 0 || done > total {
        return None;
    }
    Some((done, total))
}

pub(crate) fn parse_croc_total_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    let starts_ok = lower.starts_with("sending ") || lower.starts_with("receiving ");
    let looks_like_session_summary = lower.contains(" file (") || lower.contains(" files (");
    if !(starts_ok && looks_like_session_summary) {
        return None;
    }
    let open = line.rfind('(')?;
    let close = line.rfind(')')?;
    if close <= open + 1 {
        return None;
    }
    let inside = line.get(open + 1..close)?.trim();
    parse_croc_header_size(inside)
}

// ── Croc progressbar frame parsing (schollz/progressbar v3 output) ───
//
// Croc renders one progressbar per file on stderr using \r-delimited redraws.
// With stderr piped (no TTY, colors disabled) a frame looks like:
//
//   \r<filename>  56% |███████             | (56.2 MB/600.7 MB, 4.46 MB/s) [1m3s:2m3s]
//
// The final 100% render omits the [elapsed:eta] bracket. Sizes use SI units
// (base-1000 kB/MB/GB). This parser extracts exact byte counts, speed and ETA.

#[derive(Debug, Clone, PartialEq)]
pub struct CrocBarFrame {
    pub file_name: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: Option<f64>,
    pub eta_secs: Option<f64>,
    /// Per-file completion counter (" 1/4") appended to the final frame line.
    pub file_index: Option<u64>,
    pub file_count: Option<u64>,
}

/// Multiplier for croc's humanized units. Decimal units (kB/MB/...) are
/// base-1000 as used by progressbar's `humanizeBytes`; binary units stay at 1024.
pub(crate) fn croc_unit_multiplier(unit: &str) -> Option<f64> {
    fn prefix_power(u: &str) -> Option<i32> {
        match u {
            "k" => Some(1),
            "m" => Some(2),
            "g" => Some(3),
            "t" => Some(4),
            "p" => Some(5),
            "e" => Some(6),
            _ => None,
        }
    }
    let lower = unit.trim().to_lowercase();
    if lower == "b" {
        return Some(1.0);
    }
    if let Some(stripped) = lower.strip_suffix("ib") {
        return Some(1024f64.powi(prefix_power(stripped)?));
    }
    Some(1000f64.powi(prefix_power(lower.strip_suffix('b')?)?))
}

/// Parses Go `time.Duration.String()` output like "45s", "2m3s", "1h4m5s".
pub(crate) fn parse_go_duration(text: &str) -> Option<f64> {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.is_empty() || !chars[0].is_ascii_digit() {
        return None;
    }
    let mut total = 0.0f64;
    let mut i = 0usize;
    while i < chars.len() {
        let num_start = i;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
            i += 1;
        }
        if num_start == i {
            return None;
        }
        let value: f64 = chars[num_start..i].iter().collect::<String>().parse().ok()?;
        let unit_start = i;
        while i < chars.len() && !chars[i].is_ascii_digit() && chars[i] != '.' {
            i += 1;
        }
        let unit: String = chars[unit_start..i].iter().collect();
        let mul = match unit.as_str() {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            "us" | "µs" => 0.000001,
            "ns" => 0.000000001,
            _ => return None,
        };
        total += value * mul;
    }
    Some(total)
}

/// Parses "(done/total[, speed])" stats where sizes are either "A/B UNIT"
/// (shared suffix, e.g. "56.2/600.7 MB") or "A UNIT_A/B UNIT_B"
/// (different suffixes, e.g. "210 MB/5 GB").
pub(crate) fn parse_croc_size_pair(part: &str) -> Option<(u64, u64)> {
    let tokens: Vec<&str> = part.split_whitespace().collect();
    let (done, total) = match tokens.len() {
        2 => {
            let mult = croc_unit_multiplier(tokens[1])?;
            let (a, b) = tokens[0].split_once('/')?;
            (
                a.trim().parse::<f64>().ok()? * mult,
                b.trim().parse::<f64>().ok()? * mult,
            )
        }
        3 => {
            let (unit_a, total_num) = tokens[1].split_once('/')?;
            let mult_a = croc_unit_multiplier(unit_a)?;
            let mult_b = croc_unit_multiplier(tokens[2])?;
            (
                tokens[0].parse::<f64>().ok()? * mult_a,
                total_num.parse::<f64>().ok()? * mult_b,
            )
        }
        _ => return None,
    };
    if done < 0.0 || total <= 0.0 {
        return None;
    }
    Some((done as u64, total as u64))
}

pub(crate) fn parse_croc_speed_part(part: &str) -> Option<f64> {
    let speed = part.trim();
    let value_part = speed.strip_suffix("/s")?;
    let mut tokens = value_part.split_whitespace();
    let num: f64 = tokens.next()?.parse().ok()?;
    let unit = tokens.next()?;
    if tokens.next().is_some() {
        return None;
    }
    let mult = croc_unit_multiplier(unit)?;
    if num < 0.0 {
        return None;
    }
    Some(num * mult)
}

/// Finds the `%` token of a bar frame and validates the `|...|` bar after it.
/// Returns the byte index of `%` and the start index of its digit run.
pub(crate) fn find_croc_percent_token(s: &str) -> Option<(usize, usize)> {
    for (idx, ch) in s.char_indices() {
        if ch != '%' {
            continue;
        }
        let before = &s[..idx];
        let digits: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.is_empty() || digits.len() > 3 {
            continue;
        }
        let after = s[idx + 1..].trim_start();
        let Some(inner) = after.strip_prefix('|') else {
            continue;
        };
        let Some(close) = inner.find('|') else {
            continue;
        };
        // Bar content is saucer/padding glyphs only; reject prose like "|note|".
        if !inner[..close].is_empty()
            && !inner[..close]
                .chars()
                .any(|c| c.is_ascii_alphanumeric() && c != '=')
        {
            return Some((idx, idx - digits.len()));
        }
    }
    None
}

/// Parses one redraw of croc's per-file progressbar into structured data.
pub fn parse_croc_bar_frame(line: &str) -> Option<CrocBarFrame> {
    let s = line.trim();
    let (pct_idx, digits_start) = find_croc_percent_token(s)?;
    let percent: u32 = s[digits_start..pct_idx].parse().ok()?;
    if percent > 100 {
        return None;
    }

    let after_bar = s[pct_idx + 1..].trim_start();
    let inner = after_bar.strip_prefix('|')?;
    let close = inner.find('|')?;
    let rest = inner[close + 1..].trim_start();

    let stats = rest.strip_prefix('(')?;
    let stats_close = stats.rfind(')')?;
    let body = &stats[..stats_close];
    let tail = stats[stats_close + 1..].trim();

    let mut parts = body.split(',');
    let size_part = parts.next()?.trim();
    let speed_bps = parts.next().and_then(parse_croc_speed_part);
    if parts.next().is_some() {
        return None;
    }

    let (done_bytes, total_bytes) = parse_croc_size_pair(size_part)?;

    // Optional "[elapsed:eta]" tail; absent on the finished 100% render, where
    // croc instead appends the per-file completion counter (" 1/4").
    let mut rest = tail;
    let mut eta_secs = None;
    if rest.starts_with('[') {
        if let Some(close) = rest.find(']') {
            eta_secs = rest[1..close]
                .split_once(':')
                .and_then(|(_, remaining)| parse_go_duration(remaining));
            rest = rest[close + 1..].trim();
        }
    }
    let counter = rest.split_whitespace().next().unwrap_or("");
    let (file_index, file_count) = match counter.split_once('/') {
        Some((a, b))
            if !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit()) =>
        {
            match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(i), Ok(n)) => (Some(i), Some(n)),
                _ => (None, None),
            }
        }
        _ => (None, None),
    };

    Some(CrocBarFrame {
        file_name: s[..digits_start].trim().to_string(),
        done_bytes,
        total_bytes,
        speed_bps,
        eta_secs,
        file_index,
        file_count,
    })
}

/// Formats seconds like croc's UI: "45s", "2m 3s", "1h 4m".
pub fn format_eta_compact(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "--".to_string();
    }
    let secs = secs.round() as u64;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub(crate) fn parse_sendme_imported_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    if !(lower.starts_with("imported directory ") || lower.starts_with("imported file ")) {
        return None;
    }
    let mut parts = line.split(',');
    let _path_part = parts.next()?;
    let size_part = parts.next()?.trim();
    parse_size_prefix(size_part)
}

pub(crate) fn parse_sendme_total_files_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    let start = lower.find("importing ")?;
    let tail = lower.get(start + "importing ".len()..)?;
    let mut parts = tail.split_whitespace();
    let total = parts.next()?.parse::<u64>().ok()?;
    let unit = parts.next().unwrap_or_default();
    if !unit.starts_with("file") {
        return None;
    }
    Some(total)
}

pub(crate) fn parse_sendme_item_index(line: &str) -> Option<u64> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0] == "i" {
            if let Ok(raw) = pair[1].parse::<u64>() {
                return Some(raw.saturating_add(1));
            }
        }
    }
    None
}

pub(crate) fn parse_sendme_r_counter(line: &str) -> Option<(u64, u64)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0] == "r" {
            let raw = pair[1]
                .trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
            let (done_s, total_s) = raw.split_once('/')?;
            let done = done_s.parse::<u64>().ok()?;
            let total = total_s.parse::<u64>().ok()?;
            return Some((done, total));
        }
    }
    None
}

pub(crate) fn parse_sendme_r_payload_progress(line: &str) -> Option<(u64, u64)> {
    let (done, total) = parse_sendme_r_counter(line)?;
    if total == 0 || done > total {
        return None;
    }
    Some((done, total))
}

pub(crate) fn is_sendme_sender_request_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("n ")
        && trimmed.contains(" r ")
        && trimmed.contains(" i ")
        && trimmed.contains(" # ")
        && parse_payload_progress(trimmed).is_some()
}

pub(crate) fn parse_payload_progress(line: &str) -> Option<(u64, u64)> {
    let words: Vec<&str> = line.split_whitespace().collect();

    // Pattern A: "11/11 MB"
    for w in words.windows(2) {
        let ratio =
            w[0].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let unit =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let Some((done_str, total_str)) = ratio.split_once('/') else {
            continue;
        };
        if !is_size_unit(unit) {
            continue;
        }
        let Ok(done_num) = done_str.parse::<f64>() else {
            continue;
        };
        let Ok(total_num) = total_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let mul = unit_multiplier(unit);
        return Some(((done_num * mul) as u64, (total_num * mul) as u64));
    }

    // Pattern B: "8.98 MiB/19.02 MiB"
    for w in words.windows(3) {
        let done_clean = w[0]
            .trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',')
            .to_string();
        let Ok(done_num) = done_clean.parse::<f64>() else {
            continue;
        };
        let mid =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_unit =
            w[2].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');

        let Some((done_unit, total_num_str)) = mid.split_once('/') else {
            continue;
        };
        if !is_size_unit(done_unit) || !is_size_unit(total_unit) {
            continue;
        }
        let Ok(total_num) = total_num_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let done = (done_num * unit_multiplier(done_unit)) as u64;
        let total = (total_num * unit_multiplier(total_unit)) as u64;
        if total > 0 {
            return Some((done, total));
        }
    }

    // Pattern C: "8.98 MiB / 19.02 MiB"
    for w in words.windows(5) {
        let done_str =
            w[0].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let done_unit =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let slash =
            w[2].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_str =
            w[3].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_unit =
            w[4].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        if slash != "/" {
            continue;
        }
        if !is_size_unit(done_unit) || !is_size_unit(total_unit) {
            continue;
        }
        let Ok(done_num) = done_str.parse::<f64>() else {
            continue;
        };
        let Ok(total_num) = total_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let done = (done_num * unit_multiplier(done_unit)) as u64;
        let total = (total_num * unit_multiplier(total_unit)) as u64;
        if total > 0 {
            return Some((done, total));
        }
    }
    None
}

pub(crate) fn parse_speed_hint(line: &str) -> Option<f64> {
    let words: Vec<&str> = line.split_whitespace().collect();
    for token in &words {
        if let Some(speed) = parse_speed_token(token) {
            return Some(speed);
        }
    }
    for pair in words.windows(2) {
        let n = pair[0].trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
        let u = pair[1].trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
        if let Ok(value) = n.parse::<f64>() {
            if let Some(unit) = u.strip_suffix("/s") {
                if !is_size_unit(unit) {
                    continue;
                }
                return Some(value * unit_multiplier(unit));
            }
        }
    }
    None
}

pub(crate) fn parse_speed_token(token: &str) -> Option<f64> {
    let cleaned = token.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
    let slash = cleaned.find('/')?;
    let (num_part, unit_part) = cleaned.split_at(slash);
    let unit = unit_part.strip_prefix('/')?;
    if !unit.eq_ignore_ascii_case("s")
        && !unit.eq_ignore_ascii_case("b/s")
        && !unit.eq_ignore_ascii_case("kb/s")
        && !unit.eq_ignore_ascii_case("kib/s")
        && !unit.eq_ignore_ascii_case("mb/s")
        && !unit.eq_ignore_ascii_case("mib/s")
        && !unit.eq_ignore_ascii_case("gb/s")
        && !unit.eq_ignore_ascii_case("gib/s")
    {
        return None;
    }
    let amount = num_part.parse::<f64>().ok()?;
    if amount < 0.0 {
        return None;
    }
    if unit.eq_ignore_ascii_case("s") {
        return None;
    }
    Some(amount * unit_multiplier(unit.trim_end_matches("/s")))
}

pub(crate) fn parse_size_prefix(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let num = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let unit = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let value = num.parse::<f64>().ok()?;
    if value < 0.0 {
        return None;
    }
    Some((value * unit_multiplier(unit)) as u64)
}

pub(crate) fn unit_multiplier(unit: &str) -> f64 {
    let lower = unit.to_lowercase();
    // Binary units are base-1024; decimal units (used by croc's CLI and
    // progressbar) are base-1000.
    match lower.as_str() {
        "b" => 1.0,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "pib" => 1024f64.powi(5),
        "eib" => 1024f64.powi(6),
        "kb" => 1000.0,
        "mb" => 1000.0 * 1000.0,
        "gb" => 1000.0 * 1000.0 * 1000.0,
        "tb" => 1000f64.powi(4),
        "pb" => 1000f64.powi(5),
        "eb" => 1000f64.powi(6),
        _ => 1.0,
    }
}

pub(crate) fn is_size_unit(unit: &str) -> bool {
    matches!(
        unit.to_lowercase().as_str(),
        "b" | "kb" | "kib" | "mb" | "mib" | "gb" | "gib" | "tb" | "tib"
    )
}

pub(crate) fn extract_croc_received_text(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    for marker in [
        "received text:",
        "text received:",
        "received text ",
        "message:",
        "received message:",
        "received:",
        "text message:",
        "text payload:",
    ] {
        if let Some(pos) = lower.find(marker) {
            let start = pos + marker.len();
            let text = trimmed.get(start..)?.trim().to_string();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }

    if lower.starts_with("text:") {
        let text = trimmed[5..].trim().to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }

    if let Some(stripped) = trimmed.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        let candidate = stripped.trim();
        if !candidate.is_empty() && candidate.len() < 2000 {
            return Some(candidate.to_string());
        }
    }

    None
}

pub(crate) fn croc_conflict_message(item: Option<&str>) -> String {
    let detail = item.map(|name| format!("\n\nAffected item: {name}\n\n")).unwrap_or_else(|| " ".into());
    format!("The file/folder you intended to download has the same name as another item at the destination.{detail}Rename that item and try a new transfer.")
}

pub(crate) fn strip_easy_sendme_wire_suffix(code: &str) -> &str {
    let code = code.trim();
    if has_easy_sendme_wire_suffix(code) {
        &code[..code.len() - 4]
    } else {
        code
    }
}

pub(crate) fn new_easy_sendme_code(code: &str) -> String {
    let code = code.trim();
    if has_easy_sendme_wire_suffix(code) { code.to_owned() } else { format!("{code}-esm") }
}

pub(crate) fn easy_sendme_code(text: &str) -> Option<&str> {
    let text = text.trim();
    if !has_easy_sendme_wire_suffix(text) {
        return None;
    }
    let base = &text[..text.len() - 4];
    (base.chars().count() >= 7 && !base.contains("://")
        && !base.chars().any(|ch| ch.is_whitespace() || ch == '\0'))
        .then_some(text)
}

pub(crate) fn normalize_sendme_ticket(text: &str) -> Option<String> {
    let trimmed = text.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(parts) = split_link_parts(trimmed) {
        if matches!(parts.scheme_lower.as_str(), "https" | "http")
            && parts.host_lower == "app.dashbeam.net"
            && matches!(parts.raw_path, "receive" | "receive/")
        {
            if let Some(query) = parts.raw_query {
                for pair in query.split('&') {
                    let Some((k, v)) = pair.split_once('=') else { continue };
                    if k.trim().eq_ignore_ascii_case("ticket") {
                        let candidate = decode_uri_query_component(v.trim());
                        let candidate = candidate.trim();
                        if valid_sendme_ticket(candidate) {
                            return Some(candidate.to_string());
                        }
                    }
                }
            }
        }
        return None;
    }
    // Accept either a raw "blob..." ticket or a full command line like
    // "sendme receive blob...".
    for token in trimmed.split_whitespace() {
        let t = token
            .trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';')
            .trim();
        if valid_sendme_ticket(t) {
            return Some(t.to_string());
        }
    }
    None
}

fn unwrap_matching_quotes(s: &str) -> Option<&str> {
    if s.len() >= 2 {
        if let Some(inner) = s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
            return Some(inner);
        }
        if let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
            return Some(inner);
        }
    }
    None
}

/// Extracts a sharing code from a simple `croc <code>` or `CROC_SECRET=<code> croc` command.
/// Leaves commands carrying `--relay` or `--pass` untouched so relay overrides are never dropped.
pub(crate) fn normalize_croc_command_code(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let unwrapped = unwrap_matching_quotes(trimmed).unwrap_or(trimmed);
    let tokens: Vec<&str> = unwrapped.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let is_safe_flag = |t: &str| matches!(t, "--yes" | "-y" | "--overwrite");
    let candidate = if let Some(secret) = tokens[0].strip_prefix("CROC_SECRET=") {
        if !tokens[1].eq_ignore_ascii_case("croc") || !tokens[2..].iter().all(|t| is_safe_flag(t)) {
            return None;
        }
        secret
    } else if tokens[0].eq_ignore_ascii_case("croc") {
        let middle = &tokens[1..tokens.len() - 1];
        if !middle.iter().all(|t| is_safe_flag(t)) {
            return None;
        }
        tokens[tokens.len() - 1]
    } else {
        return None;
    };
    let without_prose = candidate.trim_end_matches(|c: char| c == ',' || c == ';');
    let clean = unwrap_matching_quotes(without_prose).unwrap_or(without_prose).trim();
    if clean.starts_with('-')
        || clean.eq_ignore_ascii_case("send")
        || clean.contains("://")
        || clean.chars().count() < 7
        || clean.chars().any(|c| c.is_whitespace() || c == '\0')
    {
        return None;
    }
    Some(clean.to_string())
}

pub(crate) fn is_probable_croc_text_payload_line(line: &str) -> bool {
    let candidate = line.trim().trim_matches('"');
    if candidate.is_empty() || candidate.len() > 2000 {
        return false;
    }
    let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(candidate, needle);
    let looks_like_status = contains(b"connecting")
        || contains(b"securing")
        || contains(b"receiving")
        || contains(b"sending")
        || contains(b"code is")
        || contains(b"croc_secret")
        || contains(b"download")
        || contains(b"upload")
        || contains(b"mb/s")
        || contains(b"kb/s")
        || contains(b"b/s")
        || contains(b"error")
        || contains(b"failed")
        || contains(b"files")
        || contains(b"file");
    !looks_like_status
}

pub(crate) fn looks_like_file_drop_payload(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("file://") {
        return true;
    }
    if !trimmed.contains('\n') && !trimmed.contains('\r') {
        return false;
    }

    for raw in trimmed.lines() {
        let line = raw.trim().trim_matches('"');
        if line.eq_ignore_ascii_case("copy") || line.eq_ignore_ascii_case("cut") {
            return true;
        }
        if PathBuf::from(line).is_absolute() {
            return true;
        }
    }

    false
}

pub(crate) fn parse_file_drop_payload(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_matches('\0').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.eq_ignore_ascii_case("copy") || line.eq_ignore_ascii_case("cut") {
            continue;
        }
        if line.starts_with("file://") {
            if let Some(path) = path_from_file_uri(line) {
                if path.exists() {
                    out.push(path);
                }
            }
            continue;
        }

        let path = PathBuf::from(line.trim_matches('"'));
        if path.is_absolute() && path.exists() {
            out.push(path);
        }
    }

    out
}

pub(crate) fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let uri_body = uri
        .strip_prefix("file://")?
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    if uri_body.is_empty() {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        // file:///C:/path -> C:/path
        // file://localhost/C:/path -> C:/path
        let decoded = percent_decode_uri_component(uri_body);
        let cleaned = decoded.strip_prefix("localhost/").unwrap_or(&decoded);
        let trimmed = cleaned.trim_start_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let bytes = trimmed.as_bytes();
        let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if !is_drive && !decoded.starts_with('/') && !decoded.starts_with("localhost/") {
            return Some(PathBuf::from(format!("\\\\{}", trimmed.replace('/', "\\"))));
        }
        return Some(PathBuf::from(trimmed));
    }

    #[cfg(not(target_os = "windows"))]
    {
        // file:///path or file://localhost/path or file://host/path
        let normalized = if uri_body.starts_with('/') {
            uri_body.to_string()
        } else if let Some(rest) = uri_body.strip_prefix("localhost/") {
            format!("/{rest}")
        } else if let Some((_host, rest)) = uri_body.split_once('/') {
            format!("/{rest}")
        } else {
            return None;
        };
        let decoded = percent_decode_uri_component(&normalized);
        if decoded.is_empty() {
            return None;
        }
        return Some(PathBuf::from(decoded));
    }
}

pub(crate) fn percent_decode_uri_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) as u8) | (b as u8));
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

/// Recursively compute directory size in a background worker.
pub(crate) fn dir_size_capped(path: &std::path::Path, depth: u32, max_depth: u32) -> u64 {
    if depth > max_depth {
        return 0;
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| match e.file_type() {
                    Ok(ft) if ft.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                    Ok(ft) if ft.is_dir() => dir_size_capped(&e.path(), depth + 1, max_depth),
                    _ => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}
