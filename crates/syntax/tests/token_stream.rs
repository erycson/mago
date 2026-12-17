//! The token stream the parser reads from: what it hands over as trivia, when it calls the
//! token hook, and what it reports on a syntax error.
//!
//! Each test renders its result as text and compares it with a file under
//! `tests/fixtures/token_stream/`. The files were written by the stream that kept every blank
//! as trivia and read tokens through a buffer of sixteen (commit 9822bc7); a stream that
//! changes none of this gives the same text. `BLESS_TOKEN_STREAM=1 cargo test` writes them
//! again from the current stream.

#![allow(clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;

use mago_allocator::LocalArena;
use mago_database::file::FileId;
use mago_syntax::cst::TriviaKind;
use mago_syntax::cst::TriviaSequenceExt;
use mago_syntax::parser::cursor::Item;
use mago_syntax::parser::cursor::StatementCursor;
use mago_syntax::parser::parse_file_content;
use mago_syntax::parser::parse_file_content_with_settings;
use mago_syntax::settings::ParserSettings;
use mago_syntax::token::TokenFacts;
use mago_syntax::token::TokenKind;

fn check(name: &str, text: &str) {
    let path = format!("{}/tests/fixtures/token_stream/{name}.golden", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("BLESS_TOKEN_STREAM").is_some() {
        std::fs::create_dir_all(format!("{}/tests/fixtures/token_stream", env!("CARGO_MANIFEST_DIR")))
            .expect("fixtures directory");
        std::fs::write(&path, text).expect("golden file");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    if expected != text {
        let same = expected.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
        let from = same.saturating_sub(200);
        panic!(
            "{name} differs from its golden file at byte {same}:\n--- golden\n{}\n--- now\n{}",
            &expected[from..expected.len().min(same + 300)],
            &text[from..text.len().min(same + 300)],
        );
    }
}

fn file_id() -> FileId {
    FileId::new(b"t.php")
}

/// Sources that mix blanks of every kind with comments of every kind.
const COMMENT_SOURCES: &[&[u8]] = &[
    b"<?php\n\t$a  =\t1 ;  // line\r\n/* block */ $b=2;#hash\n\n/** doc */\nfunction f( $x ,\n $y ) {\n    return $x /* mid */ + $y; // tail\n}\n",
    b"<?php /*a*//*b*/ /** c */ // d\n# e\n?>text <?php /* f */ echo 1 ?>\n<?= $a /* g */ ?>\n",
    b"<?php $s = <<<EOT\n    a {$x} b\n    EOT;\n$t = <<<'N'\n  raw\n  N; // after\n/* end */",
    b"<?php/*x*/$a/**y*/=/*z*/1;//w",
    b"<?php $a = 1;   \n\n\t\r\n",
    b"<?php\n\n\n/**\n * Doc.\n */\n\n\nclass  C  extends  B  implements  I\n{\n  #[A]   /* attr */\n  public  function  m ( ) : void { }\n}\n",
    b"<html>\n<?php if ($a): ?>\n  <b>x</b>\n<?php else: /* e */ ?>\n  y\n<?php endif; ?>\n",
    b"<?php echo \"a {$b['k']} $c[0] ${d}\", 'x' /* s */, `ls  -l`;\n",
    b"<?php\n",
    b"",
    b"   <?php  ",
];

fn comments_of(trivia: impl Iterator<Item = (TriviaKind, u32, u32, Vec<u8>)>) -> String {
    let mut out = String::new();
    for (kind, start, end, value) in trivia {
        writeln!(out, "  {kind:?} {start}..{end} {:?}", String::from_utf8_lossy(&value)).expect("string write");
    }
    out
}

/// The comments of a parse of the whole file, then the comments each step of the cursor hands over.
fn render_comments(source: &[u8]) -> String {
    let arena = LocalArena::new();
    let program = parse_file_content(&arena, file_id(), source);
    let mut out = format!("errors {}\n", program.errors.len());
    out += &comments_of(program.trivia.comments().map(|t| (t.kind, t.span.start.offset, t.span.end.offset, t.value.to_vec())));

    let mut cursor = StatementCursor::new(file_id(), source, ParserSettings::default());
    let mut step_no = 0;
    loop {
        let arena = LocalArena::new();
        match cursor.next_step(&arena) {
            Ok(Some(step)) => {
                let _ = writeln!(out, "step {step_no}");
                out += &comments_of(
                    step.trivia.comments().map(|t| (t.kind, t.span.start.offset, t.span.end.offset, t.value.to_vec())),
                );
                step_no += 1;
            }
            Ok(None) => break,
            Err(error) => {
                let _ = writeln!(out, "step {step_no} error {error:?}");
                break;
            }
        }
    }
    out
}

#[test]
fn the_comments_are_the_same_with_or_without_the_blanks() {
    let mut out = String::new();
    for (index, source) in COMMENT_SOURCES.iter().enumerate() {
        let _ = writeln!(out, "== {index} {:?}", String::from_utf8_lossy(source));
        out += &render_comments(source);
    }
    check("comments", &out);
}

#[test]
fn the_trivia_holds_only_comments() {
    for source in COMMENT_SOURCES {
        let arena = LocalArena::new();
        let program = parse_file_content(&arena, file_id(), source);
        assert!(program.trivia.iter().all(|t| t.kind.is_comment()), "{:?}", String::from_utf8_lossy(source));

        let mut cursor = StatementCursor::new(file_id(), source, ParserSettings::default());
        loop {
            let arena = LocalArena::new();
            match cursor.next_step(&arena) {
                Ok(Some(step)) => assert!(step.trivia.iter().all(|t| t.kind.is_comment())),
                _ => break,
            }
        }
    }
}

/// Folds the kind, offset and text of each token the parser reads into one number, and counts them.
fn record(facts: &mut TokenFacts, kind: TokenKind, offset: u32, value: &[u8]) {
    let mut hash = if facts.words[1] == 0 { 0xcbf2_9ce4_8422_2325 } else { facts.words[0] };
    let kind = format!("{kind:?}");
    for byte in kind.bytes().chain(offset.to_le_bytes()).chain(value.iter().copied()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    facts.words[0] = hash;
    facts.words[1] += 1;
}

/// A file of every construct the parser looks ahead for, repeated until it fills the buffer of the stream
/// many times over.
fn big_source() -> Vec<u8> {
    let block: &[u8] = b"
namespace N\\M;
use A\\B, function A\\f, const A\\C;
use A\\{B as D, function g, const H};
/** The doc. */
#[Attr(1, x: 2)]
abstract class K extends P implements I, J {
    use T { a as protected b; }
    public const X = 1 + 2 * 3;
    private static ?int $s = null;
    public function __construct(public readonly int $a = 0, protected ?string &$b = null, ...$rest) {}
    #[Override] public static function m(int|string $x, \\Foo&\\Bar $y): static|null {
        static $n = 0;
        $f = static fn(int $z): int => $z + $n;
        $g = function &(array $q) use (&$n, $x): array { return [...$q, 'k' => [1, 2, 3][0] ?? 4]; };
        foreach ($x as $k => [$a, 'b' => $b]) { if ($a <=> $b) { continue 2; } elseif ($k) { break; } else { goto end; } }
        end:
        switch ($x) { case 1: case 2: echo \"a {$x['i']} $y->p[0] ${z}\"; break; default: print <<<EOT
            heredoc {$x->y}
            EOT;
        }
        try { throw new class(1) extends Exception { public function __toString(): string { return 'x'; } }; }
        catch (A | B $e) { yield from $e; } finally { unset($a, $b); }
        return match (true) { $x > 1, $x < -1 => $x ** 2, default => (int) $x ?: (float) $y, };
    }
}
interface I2 extends I { const Y = 'y'; public function f(); }
trait T2 { abstract protected function g(): void; }
enum E: string implements I { case A = 'a'; case B = 'b'; public static function from2(string $v): self { return self::from($v); } }
function &gen(int ...$n): iterable { foreach ($n as $v) { yield $v => $v * 2; } }
function enum() {} function readonly() {} const fn_ = 1;
declare(strict_types=1);
echo $a?->b?->c(...), A::B, static::class, $$v, ${'x'}, @$y[1][2], new K(...[1, 2]), clone $o, !empty($e), isset($a, $b), list($p, , $q) = $r;
?>
inline <b>html</b> <?= $e ?>
<?php /* between */ # hash
";
    let mut out = b"<?php\n".to_vec();
    for _ in 0..40 {
        out.extend_from_slice(block);
    }
    out
}

/// The files the hook is checked on: every fixture of the crate, the sources above and one large file.
fn hook_sources() -> Vec<(String, Vec<u8>)> {
    let mut sources = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures"))
        .expect("fixtures")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "php"))
        .collect();
    names.sort();
    for path in names {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        sources.push((name, std::fs::read(&path).expect("fixture")));
    }
    for (index, source) in COMMENT_SOURCES.iter().enumerate() {
        sources.push((format!("comments-{index}"), source.to_vec()));
    }
    for (index, source) in ERROR_SOURCES.iter().enumerate() {
        sources.push((format!("error-{index}"), source.to_vec()));
    }
    sources.push(("big".into(), big_source()));
    sources
}

#[test]
fn the_hook_sees_the_same_tokens_in_the_same_order() {
    let settings = ParserSettings { token_hook: Some(record), ..ParserSettings::default() };
    let mut out = String::new();
    for (name, source) in hook_sources() {
        let arena = LocalArena::new();
        let program = parse_file_content_with_settings(&arena, file_id(), &source, settings);
        let facts = &program.token_facts;
        let _ = writeln!(out, "{name}: whole {} tokens {:016x} errors {}", facts.words[1], facts.words[0], program.errors.len());

        // The cursor hands the facts over after each step: what each step has read is part of the contract.
        let mut cursor = StatementCursor::new(file_id(), &source, settings);
        let mut pieces = Vec::new();
        loop {
            let arena = LocalArena::new();
            let more = match cursor.next_step(&arena) {
                Ok(Some(_)) => true,
                Ok(None) | Err(_) => false,
            };
            pieces.push(cursor.take_facts().words[1]);
            if !more {
                break;
            }
        }
        let _ = writeln!(out, "{name}: steps {pieces:?}");
    }
    check("hook", &out);
}

/// Programs that do not parse: the end of the file in the middle of something, a stray closer,
/// a keyword without its name, a string that does not close, a lexer error met while looking ahead.
const ERROR_SOURCES: &[&[u8]] = &[
    b"<?php $a = 1 +",
    b"<?php $a = ;",
    b"<?php }",
    b"<?php function f() { } }",
    b"<?php enum(1);",
    b"<?php enum",
    b"<?php enum E {",
    b"<?php function",
    b"<?php function (",
    b"<?php function f(",
    b"<?php function f(int $a,, $b) {}",
    b"<?php class",
    b"<?php class C {",
    b"<?php class C { public function }",
    b"<?php abstract final class C {}",
    b"<?php $s = \"abc",
    b"<?php $s = 'abc",
    b"<?php $s = <<<EOT\nabc\n",
    b"<?php echo \"a $b->\";",
    b"<?php echo 1; ?> ?>",
    b"<?php $a = ?>",
    b"<?php if (",
    b"<?php if ($a) { echo 1;",
    b"<?php foreach ($a as ) {}",
    b"<?php match ($a) { 1 => }",
    b"<?php use ;",
    b"<?php use function;",
    b"<?php use A\\{B, };",
    b"<?php namespace ;",
    b"<?php $a = [1, 2",
    b"<?php $a->",
    b"<?php $a::",
    b"<?php try { }",
    b"<?php fn($x) => ;",
    b"<?php $x = new;",
    b"<?php goto ;",
    b"<?php declare(ticks=) ;",
    b"<?php 1 2 3",
    b"<?php $a = 1 +* 2;",
    b"<?php static fn(",
    b"<?php readonly",
    b"<?php /* unterminated",
    b"<?php $a = 1 /* x",
    b"<?php $a = 08;",
    b"<?php $a = \x01 1;",
    b"<?php static 08;",
    b"<?php function 08",
    b"<?php use 08;",
    b"<?php a: 08",
    b"<?php a /* x",
    b"<?php $a = $b ?? \x01;",
    b"<?php $a = (int",
    b"<?php #[A",
    b"<?php #[A] 1;",
    b"<?php interface I { public function f() }",
    b"<?php echo 1\n\n  // c\n  echo 2;",
    b"<?php\n\n  $a = [\n    1,\n    2\n  \n",
];

fn render_errors(source: &[u8]) -> String {
    let arena = LocalArena::new();
    let program = parse_file_content(&arena, file_id(), source);
    let mut out = format!("errors {}\n", program.errors.len());
    for error in program.errors {
        let _ = writeln!(out, "  {error:?}");
    }

    let mut cursor = StatementCursor::new(file_id(), source, ParserSettings::default());
    loop {
        let arena = LocalArena::new();
        match cursor.next_step(&arena) {
            Ok(Some(step)) => {
                let kind = match step.item {
                    Item::Statement(_) => "statement",
                    Item::NamespaceStart(_) => "namespace start",
                    Item::NamespaceEnd(_) => "namespace end",
                };
                let _ = writeln!(out, "  step {kind}");
            }
            Ok(None) => {
                out += "  end\n";
                break;
            }
            Err(error) => {
                let _ = writeln!(out, "  step error {error:?}");
                break;
            }
        }
    }
    out
}

#[test]
fn a_syntax_error_is_reported_where_and_as_it_always_was() {
    let mut out = String::new();
    for (index, source) in ERROR_SOURCES.iter().enumerate() {
        let _ = writeln!(out, "== {index} {:?}", String::from_utf8_lossy(source));
        out += &render_errors(source);
    }
    check("errors", &out);
}
