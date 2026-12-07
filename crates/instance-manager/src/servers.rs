//! Saved Minecraft servers (`servers.dat`) and Server List Ping.
//!
//! The game keeps the multiplayer list in `<game-dir>/servers.dat`:
//! NBT whose root compound holds a `servers` list of compounds
//! (`name`, `ip`, optional base64 `icon`). The file comes in three
//! shapes and the reader sniffs the header the same way the game
//! itself does: gzip magic (`1F 8B`), zlib magic (`78 xx`), or raw
//! uncompressed NBT — modern versions of the game write it plain
//! (a real file starts with `0A 00 00`). This module only READS
//! that file — the game itself owns the list, so Stratus never
//! writes it. Addresses from the file are untrusted input and go
//! through [`ServerAddress`] validation before use.
//!
//! Player counts come from the Minecraft Server List Ping
//! (handshake with next-state `status`, status request, then a
//! ping/pong round trip). The ping is blocking socket I/O with a
//! short timeout and runs in `spawn_blocking` at the command layer
//! so it never stalls the async runtime; any failure degrades to
//! "offline" instead of failing the list.

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use launcher_core::{LauncherError, Result, ServerAddress};
use uuid::Uuid;

use crate::instance_manager::InstanceManager;

/// A server saved in the instance's `servers.dat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedServer {
    /// Display name from `servers.dat` (falls back to the
    /// address when the file has no name).
    pub name: String,
    pub address: ServerAddress,
    /// Raw base64 PNG from the `icon` field, when present and
    /// well-formed. The frontend renders it as
    /// `data:image/png;base64,…`.
    pub icon: Option<String>,
}

/// Result of a Server List Ping. `online == false` means the
/// server did not answer (or answered garbage) — the UI shows
/// "offline" instead of failing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    pub online: bool,
    pub players_online: Option<u32>,
    pub players_max: Option<u32>,
    pub version: Option<String>,
    pub motd: Option<String>,
    pub latency_ms: Option<u64>,
}

impl ServerStatus {
    pub fn offline() -> Self {
        Self {
            online: false,
            players_online: None,
            players_max: None,
            version: None,
            motd: None,
            latency_ms: None,
        }
    }
}

impl InstanceManager {
    /// Servers saved in the instance's `servers.dat`. An instance
    /// that never opened multiplayer has no file and returns an
    /// empty list; a corrupt file is an error the UI can show.
    pub fn list_servers(&self, id: Uuid) -> Result<Vec<SavedServer>> {
        let instance = self.get_instance(id)?;
        let game_dir = crate::layout::SharedLayout::game_dir(&instance);
        read_servers_dat(&game_dir)
    }
}

/// Decode the bytes of `servers.dat`, sniffing the shape from
/// the header the way the game itself does: gzip magic
/// (`1F 8B`), zlib magic (`78 xx` with a valid header checksum),
/// or raw uncompressed NBT (anything else — modern versions of
/// the game write the file plain). The decompressed-size cap
/// applies to every shape.
fn decode_servers_dat(bytes: &[u8]) -> Result<Vec<u8>> {
    const MAX_DECOMPRESSED_BYTES: u64 = 4 << 20;

    let mut out = Vec::new();
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        GzDecoder::new(bytes)
            .take(MAX_DECOMPRESSED_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| {
                LauncherError::validation(format!("servers.dat is not valid gzip NBT: {e}"))
            })?;
    } else if bytes.len() >= 2
        && bytes[0] == 0x78
        && (u16::from(bytes[0]) * 256 + u16::from(bytes[1])) % 31 == 0
    {
        flate2::read::ZlibDecoder::new(bytes)
            .take(MAX_DECOMPRESSED_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| {
                LauncherError::validation(format!("servers.dat is not valid zlib NBT: {e}"))
            })?;
    } else {
        // Raw uncompressed NBT. The 1 MiB file cap in
        // `read_servers_dat` already bounds this.
        out = bytes.to_vec();
    }
    if out.len() as u64 > MAX_DECOMPRESSED_BYTES {
        return Err(LauncherError::validation(
            "servers.dat is too large when decompressed (max 4 MiB)",
        ));
    }
    Ok(out)
}

/// Read `servers.dat` from a game directory. Missing file means
/// an empty list; anything else wrong is an error.
pub fn read_servers_dat(game_dir: &Path) -> Result<Vec<SavedServer>> {
    const MAX_FILE_BYTES: u64 = 1 << 20;

    let path = game_dir.join("servers.dat");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let meta = std::fs::metadata(&path)
        .map_err(|e| LauncherError::Operation(format!("could not read servers.dat: {e}")))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(LauncherError::validation(
            "servers.dat is too large (max 1 MiB)",
        ));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| LauncherError::Operation(format!("could not read servers.dat: {e}")))?;
    let decompressed = decode_servers_dat(&bytes)?;
    let root = NbtReader::new(&decompressed).read_root()?;
    let servers = root
        .as_compound()
        .and_then(|entries| {
            entries
                .iter()
                .find(|(name, _)| name == "servers")
                .map(|(_, value)| value)
        })
        .and_then(|value| value.as_list())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for entry in servers {
        let Some(entries) = entry.as_compound() else {
            continue;
        };
        let ip = match entries
            .iter()
            .find(|(name, _)| name == "ip")
            .and_then(|(_, value)| value.as_str())
        {
            Some(ip) => ip,
            None => continue,
        };
        let Ok(address) = ServerAddress::parse(ip) else {
            continue;
        };
        let name = entries
            .iter()
            .find(|(name, _)| name == "name")
            .and_then(|(_, value)| value.as_str())
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .map(|name| name.chars().take(256).collect())
            .unwrap_or_else(|| address.to_address_string());
        let icon = entries
            .iter()
            .find(|(name, _)| name == "icon")
            .and_then(|(_, value)| value.as_str())
            .filter(|icon| valid_base64_png(icon))
            .map(|icon| icon.to_string());
        out.push(SavedServer {
            name,
            address,
            icon,
        });
    }
    Ok(out)
}

/// The `icon` field is a base64 PNG. Only the shape is checked
/// here (length + alphabet); the frontend renders whatever
/// decodes, and a bad image simply fails to render.
fn valid_base64_png(icon: &str) -> bool {
    const MAX_ICON_CHARS: usize = 128 * 1024;
    !icon.is_empty()
        && icon.len() <= MAX_ICON_CHARS
        && icon
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

// ---------------------------------------------------------------------
// Minimal NBT reader
// ---------------------------------------------------------------------

/// NBT tag ids.
const TAG_END: u8 = 0;
const TAG_BYTE: u8 = 1;
const TAG_SHORT: u8 = 2;
const TAG_INT: u8 = 3;
const TAG_LONG: u8 = 4;
const TAG_FLOAT: u8 = 5;
const TAG_DOUBLE: u8 = 6;
const TAG_BYTE_ARRAY: u8 = 7;
const TAG_STRING: u8 = 8;
const TAG_LIST: u8 = 9;
const TAG_COMPOUND: u8 = 10;
const TAG_INT_ARRAY: u8 = 11;
const TAG_LONG_ARRAY: u8 = 12;

/// A parsed NBT value. Only the shapes `servers.dat` needs are
/// exposed; the rest parse (and are skipped by callers).
#[derive(Debug, Clone, PartialEq)]
enum NbtValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<NbtValue>),
    Compound(Vec<(String, NbtValue)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl NbtValue {
    fn as_compound(&self) -> Option<&Vec<(String, NbtValue)>> {
        match self {
            NbtValue::Compound(entries) => Some(entries),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&Vec<NbtValue>> {
        match self {
            NbtValue::List(items) => Some(items),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            NbtValue::String(text) => Some(text),
            _ => None,
        }
    }
}

/// A small big-endian NBT reader with depth and node caps, so a
/// hostile `servers.dat` cannot recurse or allocate without
/// bound.
struct NbtReader<'a> {
    data: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl<'a> NbtReader<'a> {
    const MAX_DEPTH: usize = 32;
    const MAX_NODES: usize = 100_000;

    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            nodes: 0,
        }
    }

    /// Read the root tag: a compound (the name is ignored).
    fn read_root(&mut self) -> Result<NbtValue> {
        let tag = self.byte()?;
        if tag != TAG_COMPOUND {
            return Err(LauncherError::validation(
                "servers.dat root is not a compound tag",
            ));
        }
        let _name = self.string()?;
        self.read_payload(tag, 0)
    }

    fn read_payload(&mut self, tag: u8, depth: usize) -> Result<NbtValue> {
        if depth > Self::MAX_DEPTH {
            return Err(LauncherError::validation("servers.dat is nested too deep"));
        }
        self.nodes += 1;
        if self.nodes > Self::MAX_NODES {
            return Err(LauncherError::validation("servers.dat has too many tags"));
        }
        Ok(match tag {
            TAG_BYTE => NbtValue::Byte(self.byte()? as i8),
            TAG_SHORT => NbtValue::Short(self.i16()?),
            TAG_INT => NbtValue::Int(self.i32()?),
            TAG_LONG => NbtValue::Long(self.i64()?),
            TAG_FLOAT => NbtValue::Float(f32::from_bits(self.i32()? as u32)),
            TAG_DOUBLE => NbtValue::Double(f64::from_bits(self.i64()? as u64)),
            TAG_BYTE_ARRAY => {
                let len = self.i32()?;
                if len < 0 || len as usize > self.remaining() {
                    return Err(self.truncated());
                }
                let bytes = self.take(len as usize)?.to_vec();
                NbtValue::ByteArray(bytes)
            }
            TAG_STRING => NbtValue::String(self.string()?),
            TAG_LIST => {
                let element = self.byte()?;
                let len = self.i32()?;
                if len < 0 || len as usize > self.remaining() {
                    return Err(self.truncated());
                }
                let mut items = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    items.push(self.read_payload(element, depth + 1)?);
                }
                NbtValue::List(items)
            }
            TAG_COMPOUND => {
                let mut entries = Vec::new();
                loop {
                    let tag = self.byte()?;
                    if tag == TAG_END {
                        break;
                    }
                    let name = self.string()?;
                    let value = self.read_payload(tag, depth + 1)?;
                    entries.push((name, value));
                }
                NbtValue::Compound(entries)
            }
            TAG_INT_ARRAY => {
                let len = self.i32()?;
                if len < 0 || len as usize * 4 > self.remaining() {
                    return Err(self.truncated());
                }
                let mut items = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    items.push(self.i32()?);
                }
                NbtValue::IntArray(items)
            }
            TAG_LONG_ARRAY => {
                let len = self.i32()?;
                if len < 0 || len as usize * 8 > self.remaining() {
                    return Err(self.truncated());
                }
                let mut items = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    items.push(self.i64()?);
                }
                NbtValue::LongArray(items)
            }
            _ => {
                return Err(LauncherError::validation(format!(
                    "servers.dat has an unknown NBT tag: {tag}"
                )));
            }
        })
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn truncated(&self) -> LauncherError {
        LauncherError::validation("servers.dat is truncated")
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        if self.remaining() < len {
            return Err(self.truncated());
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(*self.take(1)?.first().unwrap())
    }

    fn i16(&mut self) -> Result<i16> {
        let bytes = self.take(2)?;
        Ok(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn i32(&mut self) -> Result<i32> {
        let bytes = self.take(4)?;
        Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i64(&mut self) -> Result<i64> {
        let bytes = self.take(8)?;
        Ok(i64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn string(&mut self) -> Result<String> {
        let len = self.i16()?;
        if len < 0 || len as usize > self.remaining() {
            return Err(self.truncated());
        }
        let bytes = self.take(len as usize)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| LauncherError::validation("servers.dat has an invalid UTF-8 string"))
    }
}

// ---------------------------------------------------------------------
// Server List Ping (Minecraft status protocol, 1.7+)
// ---------------------------------------------------------------------

/// Protocol version sent in the status handshake. The server
/// answers with its own version regardless; 765 is 1.20.4.
const STATUS_PROTOCOL_VERSION: i32 = 765;

/// Ping a Minecraft server. Blocking socket I/O — call from
/// `spawn_blocking`. Any failure (DNS, connect, malformed
/// reply, timeout) returns an offline status instead of an
/// error, so one dead server never breaks the list.
pub fn ping_server(address: &ServerAddress, timeout: Duration) -> ServerStatus {
    let deadline = Instant::now() + timeout;
    let addrs = match (address.host.as_str(), address.port).to_socket_addrs() {
        Ok(addrs) => addrs.collect::<Vec<_>>(),
        Err(_) => return ServerStatus::offline(),
    };
    let mut stream = None;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return ServerStatus::offline();
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(socket) => {
                stream = Some(socket);
                break;
            }
            Err(_) => continue,
        }
    }
    let mut stream = match stream {
        Some(stream) => stream,
        None => return ServerStatus::offline(),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let started = Instant::now();
    if write_status_request(&mut stream, address).is_err() {
        return ServerStatus::offline();
    }
    let reply = match read_packet(&mut stream) {
        Ok(reply) => reply,
        Err(_) => return ServerStatus::offline(),
    };
    let json = match parse_packet_string(&reply) {
        Some(json) => json,
        None => return ServerStatus::offline(),
    };
    let mut status = parse_status_json(&json);
    if !status.online {
        return ServerStatus::offline();
    }
    // Ping/pong round trip for the latency. A server that
    // answers status but not ping is still online.
    let payload = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut packet = Vec::new();
    write_varint(&mut packet, 1);
    packet.extend_from_slice(&payload.to_be_bytes());
    if write_framed(&mut stream, &packet).is_ok() {
        if let Ok(pong) = read_packet(&mut stream) {
            if pong.len() == 9
                && pong[0] == 1
                && i64::from_be_bytes(pong[1..9].try_into().unwrap()) == payload
            {
                status.latency_ms = Some(started.elapsed().as_millis() as u64);
            }
        }
    }
    status
}

/// Handshake (next state: status) + status request, as framed
/// packets.
fn write_status_request(stream: &mut TcpStream, address: &ServerAddress) -> std::io::Result<()> {
    let mut handshake = Vec::new();
    write_varint(&mut handshake, 0);
    write_varint(&mut handshake, STATUS_PROTOCOL_VERSION);
    write_mc_string(&mut handshake, &address.host);
    handshake.extend_from_slice(&address.port.to_be_bytes());
    write_varint(&mut handshake, 1);
    write_framed(stream, &handshake)?;
    let mut request = Vec::new();
    write_varint(&mut request, 0);
    write_framed(stream, &request)
}

fn write_framed(stream: &mut TcpStream, packet: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut framed = Vec::with_capacity(packet.len() + 4);
    write_varint(&mut framed, packet.len() as i32);
    framed.extend_from_slice(packet);
    stream.write_all(&framed)
}

/// Read one length-prefixed packet and return its content
/// (packet id varint included). Callers strip the id with
/// [`parse_packet_string`] (status reply) or read it directly
/// (pong).
fn read_packet(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    const MAX_PACKET_BYTES: usize = 1 << 20;
    let len = read_varint(stream)?;
    if len < 0 || len as usize > MAX_PACKET_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "status packet too large",
        ));
    }
    let mut buf = vec![0u8; len as usize];
    stream.read_exact(&mut buf)?;
    Ok(buf)
}

fn write_varint(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn write_mc_string(out: &mut Vec<u8>, text: &str) {
    write_varint(out, text.len() as i32);
    out.extend_from_slice(text.as_bytes());
}

fn read_varint(stream: &mut TcpStream) -> std::io::Result<i32> {
    let mut value: i32 = 0;
    let mut shift = 0;
    loop {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte)?;
        value |= ((byte[0] & 0x7F) as i32) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= 35 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "varint too long",
            ));
        }
    }
}

/// The status reply packet is `varint(0)` + a length-prefixed
/// UTF-8 JSON string. Returns `None` for a wrong id or a
/// malformed string.
fn parse_packet_string(packet: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    let read_varint = |pos: &mut usize| -> Option<i32> {
        let mut value: i32 = 0;
        let mut shift = 0;
        loop {
            let byte = *packet.get(*pos)?;
            *pos += 1;
            value |= ((byte & 0x7F) as i32) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
            shift += 7;
            if shift >= 35 {
                return None;
            }
        }
    };
    if read_varint(&mut pos)? != 0 {
        return None;
    }
    let len = read_varint(&mut pos)?;
    if len < 0 || pos + len as usize > packet.len() {
        return None;
    }
    String::from_utf8(packet[pos..pos + len as usize].to_vec()).ok()
}

/// Parse a status-response JSON payload (the string inside the
/// status packet, after its id varint). Pure and unit-testable.
/// The `description` may be a plain string or a chat component
/// object; formatting codes (`§x`) are stripped.
pub fn parse_status_json(text: &str) -> ServerStatus {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return ServerStatus::offline(),
    };
    let players_online = value
        .get("players")
        .and_then(|p| p.get("online"))
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    let players_max = value
        .get("players")
        .and_then(|p| p.get("max"))
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    let version = value
        .get("version")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .map(|v| v.to_string());
    let motd = value
        .get("description")
        .map(chat_text)
        .map(|text| strip_formatting_codes(&text))
        .filter(|text| !text.trim().is_empty());
    ServerStatus {
        online: true,
        players_online,
        players_max,
        version,
        motd,
        latency_ms: None,
    }
}

/// Text of a chat component: a plain string, or an object with a
/// `text` field plus optional `extra` parts.
fn chat_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Object(map) => {
            let mut out = map
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(extra) = map.get("extra").and_then(|v| v.as_array()) {
                for part in extra {
                    out.push_str(&chat_text(part));
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// Strip Minecraft formatting codes (`§` + one character).
fn strip_formatting_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            let _ = chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    // -- servers.dat fixtures: a tiny NBT encoder for tests ----

    fn nbt_string(out: &mut Vec<u8>, text: &str) {
        out.extend_from_slice(&(text.len() as u16).to_be_bytes());
        out.extend_from_slice(text.as_bytes());
    }

    fn nbt_named_string(out: &mut Vec<u8>, name: &str, value: &str) {
        out.push(TAG_STRING);
        nbt_string(out, name);
        nbt_string(out, value);
    }

    fn nbt_named_byte(out: &mut Vec<u8>, name: &str, value: u8) {
        out.push(TAG_BYTE);
        nbt_string(out, name);
        out.push(value);
    }

    /// Encode a root compound with a `servers` list of compounds
    /// (`name`, `ip`, optional `icon`) as raw uncompressed NBT.
    fn fixture_servers_nbt(entries: &[(&str, &str, Option<&str>)]) -> Vec<u8> {
        let mut nbt = Vec::new();
        nbt.push(TAG_COMPOUND);
        nbt_string(&mut nbt, "");
        nbt.push(TAG_LIST);
        nbt_string(&mut nbt, "servers");
        nbt.push(TAG_COMPOUND);
        nbt.extend_from_slice(&(entries.len() as i32).to_be_bytes());
        for (name, ip, icon) in entries {
            nbt_named_string(&mut nbt, "name", name);
            nbt_named_string(&mut nbt, "ip", ip);
            if let Some(icon) = icon {
                nbt_named_string(&mut nbt, "icon", icon);
            }
            nbt.push(TAG_END);
        }
        nbt.push(TAG_END);
        nbt
    }

    /// Same fixture, gzip-compressed (the shape older versions
    /// of the game wrote).
    fn fixture_servers_dat(entries: &[(&str, &str, Option<&str>)]) -> Vec<u8> {
        let nbt = fixture_servers_nbt(entries);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&nbt).unwrap();
        encoder.finish().unwrap()
    }

    /// Same fixture, zlib-compressed.
    fn fixture_servers_dat_zlib(entries: &[(&str, &str, Option<&str>)]) -> Vec<u8> {
        let nbt = fixture_servers_nbt(entries);
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&nbt).unwrap();
        encoder.finish().unwrap()
    }

    /// Raw NBT in the exact shape a real modern `servers.dat`
    /// has: root compound, `servers` list, one entry with the
    /// `hidden` byte first, then `ip` and `name`. Fake data —
    /// the layout is what matters.
    fn fixture_servers_dat_raw_like_game() -> Vec<u8> {
        let mut nbt = Vec::new();
        nbt.push(TAG_COMPOUND);
        nbt_string(&mut nbt, "");
        nbt.push(TAG_LIST);
        nbt_string(&mut nbt, "servers");
        nbt.push(TAG_COMPOUND);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        nbt_named_byte(&mut nbt, "hidden", 0);
        nbt_named_string(&mut nbt, "ip", "play.example.com:25746");
        nbt_named_string(&mut nbt, "name", "Servidor de Minecraft");
        nbt.push(TAG_END);
        nbt.push(TAG_END);
        nbt
    }

    fn write_fixture(dir: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("servers.dat"), bytes).unwrap();
    }

    fn tmp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("stratus-servers-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_uncompressed_servers_dat() {
        // Modern versions of the game write servers.dat as raw
        // uncompressed NBT — this is the shape a real file has
        // (it starts with `0A 00 00`, no gzip header at all).
        // Regression test: the reader used to assume gzip only
        // and failed with "not valid gzip NBT: invalid gzip header".
        let dir = tmp_dir("read-raw");
        write_fixture(&dir, &fixture_servers_dat_raw_like_game());
        let servers = read_servers_dat(&dir).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "Servidor de Minecraft");
        assert_eq!(servers[0].address.host, "play.example.com");
        assert_eq!(servers[0].address.port, 25746);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_zlib_servers_dat() {
        let dir = tmp_dir("read-zlib");
        write_fixture(
            &dir,
            &fixture_servers_dat_zlib(&[("Z", "zlib.example.com", None)]),
        );
        let servers = read_servers_dat(&dir).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "Z");
        assert_eq!(servers[0].address.host, "zlib.example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_servers_dat() {
        let dir = tmp_dir("read");
        write_fixture(
            &dir,
            &fixture_servers_dat(&[
                ("Hypixel", "mc.hypixel.net", None),
                ("Local", "127.0.0.1:25570", Some("iVBORw0KGgo=")),
            ]),
        );
        let servers = read_servers_dat(&dir).unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "Hypixel");
        assert_eq!(servers[0].address.host, "mc.hypixel.net");
        assert_eq!(servers[0].address.port, 25565);
        assert_eq!(servers[0].icon, None);
        assert_eq!(servers[1].name, "Local");
        assert_eq!(servers[1].address.port, 25570);
        assert_eq!(servers[1].icon.as_deref(), Some("iVBORw0KGgo="));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_servers_dat_is_empty() {
        let dir = tmp_dir("missing");
        assert_eq!(read_servers_dat(&dir).unwrap(), Vec::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_servers_dat_is_an_error() {
        let dir = tmp_dir("corrupt");
        write_fixture(&dir, b"this is not nbt at all");
        assert!(read_servers_dat(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entries_without_a_valid_ip_are_skipped() {
        let dir = tmp_dir("bad-ip");
        write_fixture(
            &dir,
            &fixture_servers_dat(&[
                ("Broken", "not a host!!", None),
                ("Good", "play.example.com", None),
            ]),
        );
        let servers = read_servers_dat(&dir).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "Good");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_icon_is_dropped_not_fatal() {
        let dir = tmp_dir("bad-icon");
        write_fixture(
            &dir,
            &fixture_servers_dat(&[("S", "example.com", Some("not base64 at all!!!"))]),
        );
        let servers = read_servers_dat(&dir).unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].icon, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- status JSON parsing --------------------------------------

    #[test]
    fn parses_status_json_with_string_motd() {
        let status = parse_status_json(
            r#"{"version":{"name":"1.21.1","protocol":767},"players":{"max":20,"online":7,"sample":[]},"description":"A §aMinecraft §bServer"}"#,
        );
        assert!(status.online);
        assert_eq!(status.players_online, Some(7));
        assert_eq!(status.players_max, Some(20));
        assert_eq!(status.version.as_deref(), Some("1.21.1"));
        assert_eq!(status.motd.as_deref(), Some("A Minecraft Server"));
    }

    #[test]
    fn parses_status_json_with_component_motd() {
        let status = parse_status_json(
            r#"{"version":{"name":"1.20.1"},"players":{"max":100,"online":0},"description":{"text":"Hello ","extra":[{"text":"world","color":"gold"}]}}"#,
        );
        assert_eq!(status.motd.as_deref(), Some("Hello world"));
        assert_eq!(status.players_max, Some(100));
    }

    #[test]
    fn garbage_status_json_is_offline() {
        assert!(!parse_status_json("not json").online);
    }

    #[test]
    fn empty_status_json_is_online_without_fields() {
        let status = parse_status_json("{}");
        assert!(status.online);
        assert_eq!(status.players_online, None);
        assert_eq!(status.motd, None);
    }

    // -- live ping against a fake server ---------------------------

    /// A minimal fake Minecraft server: answers one status
    /// request with canned JSON, then echoes one ping packet.
    /// Read timeouts keep the thread from hanging the suite if
    /// the client side fails early.
    fn fake_server(status_json: &'static str) -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = read_packet(&mut stream);
            let _ = read_packet(&mut stream);
            let mut response = Vec::new();
            write_varint(&mut response, 0);
            write_mc_string(&mut response, status_json);
            let _ = write_framed(&mut stream, &response);
            if let Ok(ping) = read_packet(&mut stream) {
                let _ = write_framed(&mut stream, &ping);
            }
        });
        (port, handle)
    }

    #[test]
    fn ping_reports_online_with_players_and_latency() {
        let (port, handle) = fake_server(
            r#"{"version":{"name":"1.21.1"},"players":{"max":50,"online":3},"description":"Fake"}"#,
        );
        let addr = ServerAddress::new("127.0.0.1", port).unwrap();
        let status = ping_server(&addr, Duration::from_secs(3));
        assert!(status.online);
        assert_eq!(status.players_online, Some(3));
        assert_eq!(status.players_max, Some(50));
        assert_eq!(status.version.as_deref(), Some("1.21.1"));
        assert_eq!(status.motd.as_deref(), Some("Fake"));
        assert!(status.latency_ms.is_some());
        handle.join().unwrap();
    }

    #[test]
    fn ping_to_a_closed_port_is_offline() {
        // Port 1 on loopback is (practically) never listening.
        let addr = ServerAddress::new("127.0.0.1", 1).unwrap();
        let status = ping_server(&addr, Duration::from_secs(2));
        assert!(!status.online);
        assert_eq!(status.players_online, None);
    }
}
