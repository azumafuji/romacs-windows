use super::*;

const HEBREW_THEN_LATIN: &str = "\u{5D0}\u{5D1} AB";
const KISS: &str = "\u{1F469}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F469}";

impl<F, A: FnMut(char) -> Option<F>, B: FnMut(&F, char) -> bool> Coverage for (A, B) {
    type Font = F;
    fn font_for(&mut self, ch: char) -> Option<F> {
        (self.0)(ch)
    }
    fn covers(&mut self, font: &F, ch: char) -> bool {
        (self.1)(font, ch)
    }
}

fn is_hebrew(ch: char) -> bool {
    ch.script() == Script::Hebrew
}

fn runs_of(text: &str, runs: &[Run<&'static str>]) -> Vec<(&'static str, String, bool)> {
    runs.iter().map(|run| (run.font, text[run.range.clone()].to_owned(), run.rtl)).collect()
}

/// A right-to-left paragraph lays a left-to-right word out to the left of
/// the Hebrew before it, and the word keeps its own direction: one font
/// covering both scripts must not shape them as one right-to-left run.
#[test]
fn one_font_shapes_mixed_directions_as_separate_visual_runs() {
    let runs = visual_runs(HEBREW_THEN_LATIN, &mut (|_| Some("both"), |_: &&str, _: char| true));
    assert_eq!(
        runs_of(HEBREW_THEN_LATIN, &runs),
        [("both", "AB".to_owned(), false), ("both", "\u{5D0}\u{5D1} ".to_owned(), true)]
    );
}

#[test]
fn separate_fonts_keep_the_visual_order_of_their_runs() {
    let font_for = |ch: char| Some(if is_hebrew(ch) { "hebrew" } else { "latin" });
    let covers = |font: &&str, ch: char| match *font {
        "hebrew" => is_hebrew(ch) || ch == ' ',
        _ => ch.is_ascii(),
    };
    let runs = visual_runs(HEBREW_THEN_LATIN, &mut (font_for, covers));
    assert_eq!(
        runs_of(HEBREW_THEN_LATIN, &runs),
        [("latin", "AB".to_owned(), false), ("hebrew", "\u{5D0}\u{5D1} ".to_owned(), true)]
    );
}

/// The emoji font covers the sequence's emoji but no variation selector or
/// joiner of its own: the sequence still reaches it whole.
#[test]
fn an_emoji_sequence_stays_whole_in_its_font() {
    let text = format!("A{KISS}");
    let font_for = |ch: char| Some(if ch.is_ascii() { "latin" } else { "emoji" });
    let covers = |font: &&str, ch: char| match *font {
        "emoji" => matches!(ch, '\u{1F469}' | '\u{2764}'),
        _ => ch.is_ascii(),
    };
    let runs = visual_runs(&text, &mut (font_for, covers));
    assert_eq!(runs_of(&text, &runs), [("latin", "A".to_owned(), false), ("emoji", KISS.to_owned(), false)]);
}

#[test]
fn a_font_covering_two_scripts_still_shapes_them_apart() {
    let text = "A\u{411}";
    let runs = visual_runs(text, &mut (|_| Some("both"), |_: &&str, _: char| true));
    assert_eq!(runs_of(text, &runs), [("both", "A".to_owned(), false), ("both", "\u{411}".to_owned(), false)]);
}

#[test]
fn a_cluster_no_font_covers_is_left_out() {
    let runs = visual_runs("AB", &mut (|ch| (ch == 'A').then_some("latin"), |_: &&str, ch: char| ch == 'A'));
    assert_eq!(runs_of("AB", &runs), [("latin", "A".to_owned(), false)]);
}

/// A keycap is a digit, VS16 and the enclosing keycap: a text font has the
/// digit and may have the keycap mark, but the sequence is an emoji, and it
/// resolves as layout resolves it, through the emoji font.
#[test]
fn a_keycap_resolves_as_an_emoji() {
    let text = "A1\u{FE0F}\u{20E3}";
    let font_for = |ch: char| Some(if ch.is_ascii() { "mono" } else { "emoji" });
    let covers = |font: &&str, ch: char| match *font {
        "emoji" => matches!(ch, '1' | '\u{20E3}' | '\u{1F600}'),
        _ => ch.is_ascii() || ch == '\u{20E3}',
    };
    let runs = visual_runs(text, &mut (font_for, covers));
    assert_eq!(
        runs_of(text, &runs),
        [("mono", "A".to_owned(), false), ("emoji", "1\u{FE0F}\u{20E3}".to_owned(), false)]
    );
}
