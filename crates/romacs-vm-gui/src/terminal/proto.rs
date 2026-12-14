//! Protocol v4 wire records exchanged between a terminal helper and a session.
//!
//! Only Protocol v4 is spoken (`VERSIONS = 4..=4`): identified row-damage
//! deltas, reflow lineage, full cell typography including underline colours
//! and hyperlinks, cursor shape, window title, live working directory, bell,
//! OSC 52 clipboard events, and the sideband of `wire_sideband.rs`.

use std::sync::Arc;

use alacritty_terminal::grid::{ReflowedRow, SourceSpan};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use romacs_record::{ClassRange, Error, Reader, Writer};
use romacs_vm::{DEFAULT_ANSI, terminal_dim};

use super::wire_sideband::SideState;

pub const CLASS: u16 = 2;
pub const NAME: &str = "terminal";
pub const VERSION: u16 = 4;
pub const VERSIONS: std::ops::RangeInclusive<u16> = VERSION..=VERSION;

/// Bounds reassembly of the row-order header; changed rows stream separately.
pub const MAX_DAMAGE_BYTES: usize = 128 << 20;
const PACKET: usize = 1 << 20;
/// The longest hyperlink URI a row carries; a longer one is left out.
pub const MAX_URI: usize = 4096;
/// The most hyperlink URI bytes one row carries; later runs are left out.
pub const MAX_ROW_LINK_BYTES: usize = 64 << 10;

#[must_use]
pub fn helper_class() -> ClassRange {
    ClassRange::new(CLASS, NAME, VERSIONS)
}

#[must_use]
pub fn session_class() -> ClassRange {
    ClassRange::new(CLASS, NAME, VERSIONS)
}

/// Record kinds for class [`CLASS`].
pub mod kind {
    /// Session: columns u16, rows u16 (starts or resizes shell).
    pub const OPEN: u16 = 1;
    /// Session: raw bytes for the PTY.
    pub const INPUT: u16 = 2;
    /// Session: u64 `screen_gen` + raw bytes; dropped by helper if screen switched.
    pub const INPUT_GEN: u16 = 8;
    /// Session: u64 revision applied by the VM.
    pub const ACK: u16 = 3;
    /// Session: hang up the shell and terminate the helper.
    pub const CLOSE: u16 = 4;
    /// Session: reject uncommitted revision and request a fresh baseline.
    pub const REFRESH: u16 = 5;
    /// Helper: continuation chunk of a header exceeding `PACKET`.
    pub const PART: u16 = 10;
    /// Helper: final chunk of a [`super::Damage`] header.
    pub const DAMAGE: u16 = 12;
    /// Helper: changed cells streamed as whole rows in bounded packets.
    pub const ROWS: u16 = 13;
    /// Helper: marks the current revision complete.
    pub const COMMIT: u16 = 14;
}

/// Number of Alacritty palette slots.
pub const COLORS: usize = alacritty_terminal::term::color::COUNT;

/// One grid cell as transmitted over the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub c: char,
    pub zero_width: Vec<char>,
    pub fg: Color,
    pub bg: Color,
    pub underline_color: Option<Color>,
    pub flags: Flags,
    /// The cell's OSC 8 hyperlink; a run of cells shares one.
    pub hyperlink: Option<Arc<str>>,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            c: ' ',
            zero_width: Vec::new(),
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            underline_color: None,
            flags: Flags::empty(),
            hyperlink: None,
        }
    }
}

pub type Row = Vec<Cell>;

/// Terminal metadata committed alongside grid deltas.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct State {
    pub revision: u64,
    pub screen_gen: u64,
    pub columns: u16,
    pub rows: u16,
    pub mode: u32,
    pub cursor_shape: u8,
    pub running: bool,
    pub shell_foreground: bool,
    pub colors: Vec<(u16, [u8; 3])>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub bell: u64,
    pub clipboard: Option<String>,
    pub side: SideState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Damage {
    /// Zero starts an independent publication after attach or resync.
    pub base: u64,
    pub state: State,
    pub grids: Vec<GridDamage>,
}

#[expect(clippy::struct_excessive_bools, reason = "grid damage flags match wire format")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridDamage {
    pub alternate: bool,
    pub cleared: bool,
    pub reflowed: bool,
    pub drop_history: u32,
    pub keep_history: u32,
    pub history: Vec<u64>,
    pub screen: Vec<u64>,
    pub cursor_line: u16,
    pub cursor_column: u16,
    pub cursor_wraps: bool,
    pub rows: Vec<(u64, Row)>,
    pub reflow: Vec<ReflowedRow>,
}

fn color_bits(color: Color) -> u32 {
    match color {
        Color::Named(name) => name as u32,
        Color::Spec(rgb) => 1 << 24 | u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b),
        Color::Indexed(index) => 2 << 24 | u32::from(index),
    }
}

fn named(index: u32) -> NamedColor {
    use NamedColor::{
        Background, Black, Blue, BrightBlack, BrightBlue, BrightCyan, BrightForeground, BrightGreen, BrightMagenta,
        BrightRed, BrightWhite, BrightYellow, Cursor, Cyan, DimBlack, DimBlue, DimCyan, DimForeground, DimGreen,
        DimMagenta, DimRed, DimWhite, DimYellow, Foreground, Green, Magenta, Red, White, Yellow,
    };
    [
        Black, Red, Green, Yellow, Blue, Magenta, Cyan, White, BrightBlack, BrightRed, BrightGreen, BrightYellow,
        BrightBlue, BrightMagenta, BrightCyan, BrightWhite, Foreground, Background, Cursor, DimBlack, DimRed, DimGreen,
        DimYellow, DimBlue, DimMagenta, DimCyan, DimWhite, BrightForeground, DimForeground,
    ]
    .into_iter()
    .find(|name| *name as u32 == index)
    .unwrap_or(Foreground)
}

fn color_of(bits: u32) -> Color {
    let [tag, r, g, b] = bits.to_be_bytes();
    match tag {
        1 => Color::Spec(Rgb { r, g, b }),
        2 => Color::Indexed(b),
        _ => Color::Named(named(bits & 0x00ff_ffff)),
    }
}

/// Default RGB for palette INDEX when neither program nor theme sets it.
#[must_use]
pub fn default_color(index: usize) -> [u8; 3] {
    let byte = |value: usize| u8::try_from(value).unwrap_or(u8::MAX);
    match index {
        0..=15 => DEFAULT_ANSI[index],
        16..=231 => {
            let value = index - 16;
            let component = |n: usize| if n == 0 { 0 } else { byte(55 + 40 * n) };
            [component(value / 36), component(value / 6 % 6), component(value % 6)]
        }
        232..=255 => [byte((index - 232) * 10 + 8); 3],
        index if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&index) => {
            terminal_dim(DEFAULT_ANSI[index - NamedColor::DimBlack as usize])
        }
        257 => DEFAULT_ANSI[0],
        _ => DEFAULT_ANSI[7],
    }
}

pub(super) fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn boolean(reader: &mut Reader<'_>) -> Result<bool, Error> {
    match reader.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Truncated),
    }
}

fn read_many<'data, T>(
    reader: &mut Reader<'data>,
    mut read: impl FnMut(&mut Reader<'data>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    for _ in 0..reader.u32()? {
        values.push(read(reader)?);
    }
    Ok(values)
}

fn write_opt_str(writer: Writer, value: Option<&str>) -> Writer {
    match value {
        Some(text) => writer.u8(1).bytes(text.as_bytes()),
        None => writer.u8(0),
    }
}

fn read_opt_str(reader: &mut Reader<'_>) -> Result<Option<String>, Error> {
    if !boolean(reader)? {
        return Ok(None);
    }
    let bytes = reader.bytes()?;
    String::from_utf8(bytes.to_vec()).map(Some).map_err(|_| Error::Truncated)
}

fn write_ids(mut writer: Writer, ids: &[u64]) -> Writer {
    writer = writer.u32(count(ids.len()));
    for &id in ids {
        writer = writer.u64(id);
    }
    writer
}

#[must_use]
pub fn write_row(mut w: Writer, row: &[Cell]) -> Writer {
    w = w.u16(u16::try_from(row.len()).unwrap_or(u16::MAX));
    for cell in row.iter().take(usize::from(u16::MAX)) {
        w = w
            .u32(cell.c as u32)
            .u32(color_bits(cell.fg))
            .u32(color_bits(cell.bg))
            .u16(cell.flags.bits());
        match cell.underline_color {
            Some(color) => w = w.u8(1).u32(color_bits(color)),
            None => w = w.u8(0),
        }
        w = w.u8(u8::try_from(cell.zero_width.len()).unwrap_or(u8::MAX));
        for c in cell.zero_width.iter().take(usize::from(u8::MAX)) {
            w = w.u32(*c as u32);
        }
    }
    let mut budget = MAX_ROW_LINK_BYTES;
    let runs: Vec<_> = link_runs(&row[..row.len().min(usize::from(u16::MAX))])
        .into_iter()
        .filter(|(_, _, uri)| uri.len() <= MAX_URI)
        .take_while(|(_, _, uri)| budget.checked_sub(uri.len()).map(|left| budget = left).is_some())
        .collect();
    w = w.u16(u16::try_from(runs.len()).unwrap_or(u16::MAX));
    for (start, end, uri) in runs {
        w = w.u16(start).u16(end).bytes(uri.as_bytes());
    }
    w
}

/// ROW's hyperlinks as `(START, END, URI)` cell runs.
fn link_runs(row: &[Cell]) -> Vec<(u16, u16, &Arc<str>)> {
    let mut runs: Vec<(u16, u16, &Arc<str>)> = Vec::new();
    for (column, cell) in row.iter().enumerate() {
        let (Some(uri), Ok(column)) = (&cell.hyperlink, u16::try_from(column)) else { continue };
        match runs.last_mut() {
            Some((_, end, last)) if *end == column && *last == uri => *end += 1,
            _ => runs.push((column, column + 1, uri)),
        }
    }
    runs
}

/// Give ROW's cells the hyperlink runs R holds.
fn read_links(r: &mut Reader<'_>, row: &mut [Cell]) -> Result<(), Error> {
    for _ in 0..r.u16()? {
        let (start, end) = (usize::from(r.u16()?), usize::from(r.u16()?));
        let uri = r.bytes()?;
        if uri.len() > MAX_URI {
            return Err(Error::Truncated);
        }
        let uri: Arc<str> = std::str::from_utf8(uri).map_err(|_| Error::Truncated)?.into();
        let cells = row.get_mut(start..end).filter(|cells| !cells.is_empty()).ok_or(Error::Truncated)?;
        for cell in cells {
            cell.hyperlink = Some(uri.clone());
        }
    }
    Ok(())
}

/// Decode one wire row.
///
/// # Errors
/// Returns an error if the reader ends early or contains malformed fields.
pub fn read_row(r: &mut Reader<'_>) -> Result<Row, Error> {
    let character = |bits: u32| char::from_u32(bits).unwrap_or(' ');
    let mut row = (0..r.u16()?)
        .map(|_| {
            let (c, fg, bg, flags) = (
                character(r.u32()?),
                color_of(r.u32()?),
                color_of(r.u32()?),
                Flags::from_bits_truncate(r.u16()?),
            );
            let underline_color = if boolean(r)? { Some(color_of(r.u32()?)) } else { None };
            let extra = r.u8()?;
            let zero_width = (0..extra).map(|_| r.u32().map(character)).collect::<Result<_, _>>()?;
            Ok(Cell { c, zero_width, fg, bg, underline_color, flags, hyperlink: None })
        })
        .collect::<Result<Row, Error>>()?;
    read_links(r, &mut row)?;
    Ok(row)
}

impl State {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default()
            .u64(self.revision)
            .u64(self.screen_gen)
            .u16(self.columns)
            .u16(self.rows)
            .u32(self.mode)
            .u8(self.cursor_shape)
            .u8(u8::from(self.running))
            .u8(u8::from(self.shell_foreground))
            .u64(self.bell)
            .u16(u16::try_from(self.colors.len()).unwrap_or(0));
        for (index, [r, g, b]) in &self.colors {
            w = w.u16(*index).u8(*r).u8(*g).u8(*b);
        }
        w = write_opt_str(w, self.title.as_deref());
        w = write_opt_str(w, self.cwd.as_deref());
        w = write_opt_str(w, self.clipboard.as_deref());
        self.side.write(w).finish()
    }

    /// Decode a Protocol v4 [`State`] payload.
    ///
    /// # Errors
    /// Returns an error if the payload is truncated or has trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader(bytes);
        let mut state = Self {
            revision: r.u64()?,
            screen_gen: r.u64()?,
            columns: r.u16()?,
            rows: r.u16()?,
            mode: r.u32()?,
            cursor_shape: r.u8()?,
            running: boolean(&mut r)?,
            shell_foreground: boolean(&mut r)?,
            bell: r.u64()?,
            ..Self::default()
        };
        for _ in 0..r.u16()? {
            state.colors.push((r.u16()?, [r.u8()?, r.u8()?, r.u8()?]));
        }
        state.title = read_opt_str(&mut r)?;
        state.cwd = read_opt_str(&mut r)?;
        state.clipboard = read_opt_str(&mut r)?;
        state.side = SideState::read(&mut r)?;
        if !r.is_empty() {
            return Err(Error::Truncated);
        }
        Ok(state)
    }
}

impl Damage {
    pub fn header_fits(&self) -> bool {
        let mut bytes = 1024
            + self.state.colors.len() * 5
            + self.state.title.as_ref().map_or(0, String::len)
            + self.state.cwd.as_ref().map_or(0, String::len)
            + self.state.clipboard.as_ref().map_or(0, String::len)
            + self.state.side.bytes();
        for grid in &self.grids {
            bytes += (grid.history.len() + grid.screen.len()) * 8;
            for row in &grid.reflow {
                bytes += 20 + row.sources.len() * 20;
                if bytes > MAX_DAMAGE_BYTES {
                    return false;
                }
            }
        }
        bytes <= MAX_DAMAGE_BYTES
    }

    pub fn write_frames(mut self, mut send: impl FnMut(u16, &[u8]) -> bool) -> bool {
        let rows = self.grids.iter_mut().map(|grid| std::mem::take(&mut grid.rows)).collect::<Vec<_>>();
        let header = Writer::default()
            .u32(count(rows.first().map_or(0, Vec::len)))
            .u32(count(rows.get(1).map_or(0, Vec::len)))
            .bytes(&self.encode())
            .finish();
        if header.len() > MAX_DAMAGE_BYTES {
            return false;
        }
        let mut pieces = header.chunks(PACKET).peekable();
        while let Some(piece) = pieces.next() {
            let kind = if pieces.peek().is_some() { kind::PART } else { kind::DAMAGE };
            if !send(kind, piece) {
                return false;
            }
        }
        for (grid, rows) in rows.into_iter().enumerate() {
            if !write_grid_rows(u8::try_from(grid).unwrap_or(0), rows, PACKET, &mut send) {
                return false;
            }
        }
        send(kind::COMMIT, &[])
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer::default()
            .u64(self.base)
            .bytes(&self.state.encode())
            .u32(count(self.grids.len()));
        for grid in &self.grids {
            writer = grid.write(writer);
        }
        writer.finish()
    }

    /// Decode a [`Damage`] frame header.
    ///
    /// # Errors
    /// Returns an error if the payload exceeds limits, is truncated, or has invalid grid structure.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_DAMAGE_BYTES {
            return Err(Error::Oversized(count(bytes.len())));
        }
        let mut reader = Reader(bytes);
        let base = reader.u64()?;
        let state = State::decode(reader.bytes()?)?;
        if state.revision <= base || state.columns < 2 || state.rows == 0 {
            return Err(Error::Truncated);
        }
        let grids = read_many(&mut reader, GridDamage::read)?;
        if !reader.is_empty()
            || grids.len() > 2
            || (grids.len() == 2 && grids[0].alternate == grids[1].alternate)
        {
            return Err(Error::Truncated);
        }
        Ok(Self { base, state, grids })
    }
}

fn write_grid_rows(
    index: u8,
    rows: Vec<(u64, Row)>,
    packet_size: usize,
    send: &mut impl FnMut(u16, &[u8]) -> bool,
) -> bool {
    let mut packet = Vec::new();
    for (id, row) in rows {
        let bytes = write_row(Writer::default().u8(index).u64(id), &row).finish();
        // One row is one record at most: refuse what no record can carry.
        if bytes.len() > romacs_record::record::MAX_PAYLOAD as usize {
            return false;
        }
        if !packet.is_empty() && packet.len() + bytes.len() > packet_size {
            if !send(kind::ROWS, &packet) {
                return false;
            }
            packet.clear();
        }
        packet.extend_from_slice(&bytes);
    }
    packet.is_empty() || send(kind::ROWS, &packet)
}

pub struct Incoming {
    damage: Damage,
    remaining: [u32; 2],
}

impl Incoming {
    #[must_use]
    pub fn resets(&self) -> bool {
        self.damage.base == 0
    }

    /// Begin reassembling a streamed [`Damage`] from its header packet.
    ///
    /// # Errors
    /// Returns an error if the header or expected row counts are malformed.
    pub fn start(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader(bytes);
        let remaining = [reader.u32()?, reader.u32()?];
        let damage = Damage::decode(reader.bytes()?)?;
        if !reader.is_empty() {
            return Err(Error::Truncated);
        }
        for (index, &count) in remaining.iter().enumerate() {
            let available = damage.grids.get(index).map_or(0, |grid| grid.screen.len() + grid.history.len());
            if count as usize > available || damage.grids.get(index).is_some_and(|grid| !grid.rows.is_empty()) {
                return Err(Error::Truncated);
            }
        }
        Ok(Self { damage, remaining })
    }

    /// Append one `ROWS` packet to the in-flight [`Damage`].
    ///
    /// # Errors
    /// Returns an error if row counts overflow or any row is malformed.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let mut reader = Reader(bytes);
        while !reader.is_empty() {
            let index = usize::from(reader.u8()?);
            let count = self.remaining.get_mut(index).ok_or(Error::Truncated)?;
            if *count == 0 {
                return Err(Error::Truncated);
            }
            let grid = self.damage.grids.get_mut(index).ok_or(Error::Truncated)?;
            let id = reader.u64()?;
            let row = read_row(&mut reader)?;
            if row.len() > usize::from(self.damage.state.columns) {
                return Err(Error::Truncated);
            }
            grid.rows.push((id, row));
            *count -= 1;
        }
        Ok(())
    }

    /// Finish reassembly once `COMMIT` arrives.
    ///
    /// # Errors
    /// Returns an error if any expected rows are missing.
    pub fn finish(self) -> Result<Damage, Error> {
        if self.remaining != [0; 2] {
            return Err(Error::Truncated);
        }
        Ok(self.damage)
    }
}

impl GridDamage {
    fn write(&self, mut writer: Writer) -> Writer {
        writer = writer
            .u8(u8::from(self.alternate))
            .u8(u8::from(self.cleared))
            .u8(u8::from(self.reflowed))
            .u32(self.drop_history)
            .u32(self.keep_history)
            .u16(self.cursor_line)
            .u16(self.cursor_column)
            .u8(u8::from(self.cursor_wraps));
        writer = write_ids(writer, &self.history);
        writer = write_ids(writer, &self.screen);
        writer = writer.u32(count(self.rows.len()));
        for (id, row) in &self.rows {
            writer = write_row(writer.u64(*id), row);
        }
        writer = writer.u32(count(self.reflow.len()));
        for row in &self.reflow {
            writer = writer.u64(row.id).u64(row.hard_break.unwrap_or(0)).u32(count(row.sources.len()));
            for span in &row.sources {
                writer = writer
                    .u64(span.old_row)
                    .u32(count(span.old_column))
                    .u32(count(span.new_column))
                    .u32(count(span.columns));
            }
        }
        writer
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Error> {
        let alternate = boolean(reader)?;
        let cleared = boolean(reader)?;
        let reflowed = boolean(reader)?;
        let (drop_history, keep_history) = (reader.u32()?, reader.u32()?);
        let (cursor_line, cursor_column, cursor_wraps) = (reader.u16()?, reader.u16()?, boolean(reader)?);
        let history = read_many(reader, Reader::u64)?;
        let screen = read_many(reader, Reader::u64)?;
        let rows = read_many(reader, |r| Ok((r.u64()?, read_row(r)?)))?;
        let reflow = read_many(reader, |r| {
            let id = r.u64()?;
            let hard_break = r.u64()?;
            let sources = read_many(r, |r| {
                Ok(SourceSpan {
                    old_row: r.u64()?,
                    old_column: r.u32()? as usize,
                    new_column: r.u32()? as usize,
                    columns: r.u32()? as usize,
                })
            })?;
            Ok(ReflowedRow { id, sources, hard_break: (hard_break != 0).then_some(hard_break) })
        })?;
        Ok(Self {
            alternate,
            cleared,
            reflowed,
            drop_history,
            keep_history,
            history,
            screen,
            cursor_line,
            cursor_column,
            cursor_wraps,
            rows,
            reflow,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Damage {
        Damage {
            base: 7,
            state: State {
                revision: 8,
                screen_gen: 1,
                columns: 40,
                rows: 2,
                mode: 0x15,
                cursor_shape: 2,
                running: true,
                shell_foreground: true,
                colors: vec![(1, [9, 8, 7])],
                title: Some("vim".into()),
                cwd: Some("/tmp".into()),
                bell: 2,
                clipboard: Some("copied".into()),
                side: SideState { completions: vec![Some(1), None, Some(0)], ..SideState::default() },
            },
            grids: vec![GridDamage {
                alternate: false,
                cleared: false,
                reflowed: true,
                drop_history: 1,
                keep_history: 9_999,
                history: vec![2],
                screen: vec![3, 4],
                cursor_line: 1,
                cursor_column: 4,
                cursor_wraps: false,
                rows: vec![(
                    4,
                    vec![Cell {
                        c: '界',
                        zero_width: vec!['\u{301}'],
                        fg: Color::Spec(Rgb { r: 1, g: 2, b: 3 }),
                        bg: Color::Indexed(200),
                        underline_color: Some(Color::Spec(Rgb { r: 255, g: 0, b: 0 })),
                        flags: Flags::BOLD | Flags::ITALIC | Flags::UNDERCURL | Flags::STRIKEOUT,
                        hyperlink: Some("https://example.org/".into()),
                    }],
                )],
                reflow: vec![ReflowedRow {
                    id: 4,
                    hard_break: Some(4),
                    sources: vec![SourceSpan { old_row: 4, old_column: 0, new_column: 5, columns: 4 }],
                }],
            }],
        }
    }

    #[test]
    fn damage_frames_roundtrip_with_typography_and_metadata() {
        let damage = sample();
        let mut frames = Vec::new();
        assert!(damage.clone().write_frames(|kind, payload| {
            frames.push((kind, payload.to_vec()));
            true
        }));
        assert_eq!(
            frames.iter().map(|f| f.0).collect::<Vec<_>>(),
            [kind::DAMAGE, kind::ROWS, kind::COMMIT]
        );
        let mut incoming = Incoming::start(&frames[0].1).unwrap();
        incoming.push(&frames[1].1).unwrap();
        assert_eq!(incoming.finish(), Ok(damage));
    }

    #[test]
    fn hyperlink_runs_round_trip_and_bad_runs_are_refused() {
        let link: Arc<str> = "file:///tmp/a".into();
        let cell = |hyperlink: Option<&Arc<str>>| Cell { c: 'x', hyperlink: hyperlink.cloned(), ..Cell::default() };
        let row = vec![cell(None), cell(Some(&link)), cell(Some(&link)), cell(None), cell(Some(&"b".into()))];
        assert_eq!(link_runs(&row).iter().map(|(s, e, _)| (*s, *e)).collect::<Vec<_>>(), [(1, 3), (4, 5)]);
        let bytes = write_row(Writer::default(), &row).finish();
        assert_eq!(read_row(&mut Reader(&bytes)), Ok(row));
        let bad = Writer::default().u16(1);
        let bad = write_row_cells_only(bad).u16(1).u16(0).u16(5).bytes(b"x").finish();
        assert!(read_row(&mut Reader(&bad)).is_err());
    }

    #[test]
    fn rows_bound_their_links_and_never_outgrow_a_record() {
        let long: Arc<str> = format!("http://x/{}", "a".repeat(MAX_URI)).into();
        let cells = |count: usize, uri: &dyn Fn(usize) -> Arc<str>| -> Row {
            (0..count).map(|column| Cell { c: 'x', hyperlink: Some(uri(column)), ..Cell::default() }).collect()
        };
        let decoded = |row: &Row| read_row(&mut Reader(&write_row(Writer::default(), row).finish())).unwrap();
        assert!(decoded(&cells(2, &|_| long.clone())).iter().all(|cell| cell.hyperlink.is_none()), "an overlong URI is left out");
        let many = cells(4000, &|column| format!("http://x/{column:04}/{}", "b".repeat(1000)).into());
        let linked = decoded(&many).iter().filter(|cell| cell.hyperlink.is_some()).count();
        assert!(linked > 0 && linked * 1000 <= MAX_ROW_LINK_BYTES, "{linked} linked cells");
        let huge: Row = (0..usize::from(u16::MAX)).map(|_| Cell { c: 'x', zero_width: vec!['\u{301}'; 255], ..Cell::default() }).collect();
        let mut sent = 0;
        assert!(!write_grid_rows(0, vec![(1, huge)], PACKET, &mut |_, _| { sent += 1; true }), "refused, not panicked");
        assert_eq!(sent, 0);
    }

    fn write_row_cells_only(w: Writer) -> Writer {
        w.u32(u32::from('a')).u32(0).u32(0).u16(0).u8(0).u8(0)
    }

    #[test]
    fn every_named_colour_survives() {
        for index in 0..count(COLORS) {
            let name = named(index);
            assert_eq!(color_of(color_bits(Color::Named(name))), Color::Named(name));
        }
        assert!(Damage::decode(&[1, 2, 3]).is_err());
    }
}
