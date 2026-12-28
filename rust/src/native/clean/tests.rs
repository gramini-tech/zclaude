//! Each rule with a planted breach and its lawful twin.

use super::*;

const NONE: [&str; 0] = [];

fn change(path: &str, before: &str, after: &str) -> Change {
    let before = (!before.is_empty()).then(|| before.to_owned());
    Change::of_text(path.to_owned(), before, after.to_owned())
}

/// The kinds found; every name stands `uses` times in the tree.
fn kinds(changes: &[Change], asked: &str, uses: usize) -> Vec<&'static str> {
    let count = |names: &BTreeSet<&str>| -> BTreeMap<String, usize> {
        names.iter().map(|n| ((*n).to_owned(), uses)).collect()
    };
    let by = By {
        asked,
        limits: &Limits::default(),
        uses: &count,
    };
    let found = judge(changes, &by);
    found.into_iter().map(|f| f.kind).collect()
}

#[test]
fn each_rule_finds_its_breach_and_leaves_its_lawful_twin() {
    for (path, breach, lawful, kind) in [
        (
            "a.py",
            "# Added to fix the bug\nx = f()\n",
            "# Added sugar is counted apart\nx = f()\n",
            "change told",
        ),
        (
            "a.ts",
            "// This change makes it safe\nf();\n",
            "// Change events come in pairs\nf();\n",
            "change told",
        ),
        (
            "a.py",
            "x = 1  # for now, just return one\n",
            "x = 1  # the first page\n",
            "placeholder",
        ),
        (
            "a.go",
            "// parse the config file\ncfg := parseConfigFile(p)\n",
            "// The file may be a pipe\ncfg := parseConfigFile(p)\n",
            "code told again",
        ),
        (
            "a.py",
            "p = '/Users/jane/data/x.csv'\n",
            "p = '/etc/data/x.csv'\n",
            "a machine's place",
        ),
        (
            "a.py",
            "try:\n    f()\nexcept Exception:\n    pass\n",
            "try:\n    f()\nexcept KeyError:\n    pass\n",
            "error dropped",
        ),
        (
            "a.ts",
            "try { f(); } catch (e) {\n}\n",
            "try { f(); } catch (e) {\n  // The cache is only a hint.\n}\n",
            "error dropped",
        ),
        (
            "a.py",
            "x = f()  # type: ignore\n",
            "x = f()  # type: ignore  # the stub lacks it\n",
            "check off",
        ),
        (
            "a.js",
            "f();\ndebugger;\n",
            "f();\ndebuggerOf(x);\n",
            "left behind",
        ),
        (
            "notes.md",
            "It works \u{2014} always.\n",
            "It works, always.\n",
            "an em dash",
        ),
        (
            "notes.md",
            "It's worth noting that it works.\n",
            "It works.\n",
            "a run-up",
        ),
        (
            "a.py",
            "<<<<<<< HEAD\nx = 1\n",
            "x = 1 << 7\n",
            "merge mark",
        ),
        (
            "IMPLEMENTATION_SUMMARY.md",
            "Done.\n",
            "",
            "document unasked",
        ),
        ("a.py.orig", "x\n", "", "leftover"),
        ("tmp/x.py", "x = 1\n", "", "draft"),
    ] {
        assert_eq!(
            kinds(&[change(path, "", breach)], "", 2),
            [kind],
            "{breach}"
        );
        assert_eq!(kinds(&[change(path, "x", lawful)], "", 2), NONE, "{lawful}");
    }
}

#[test]
fn a_name_and_a_setting_are_wanted_when_they_are_used_or_asked_for() {
    let new = [change(
        "a.py",
        "",
        "def load_all():\n    return os.environ['LOAD_LIMIT']\n",
    )];
    assert_eq!(kinds(&new, "", 1), ["unused", "a setting unasked"]);
    assert_eq!(kinds(&new, "", 2), NONE);
    assert_eq!(kinds(&new, "", 0), NONE, "a count that failed says nothing");
    assert_eq!(kinds(&new, "Add load_all, held to LOAD_LIMIT", 1), NONE);
    let there = [change(
        "a.py",
        "def load_all():\n    return 1\n",
        "def load_all():\n    return 2\n",
    )];
    assert_eq!(kinds(&there, "", 1), NONE);
}

#[test]
fn a_value_that_is_written_again_and_again_wants_a_name() {
    let url = "https://api.example.com/v1/items";
    let twice = format!("a = get('{url}')\nb = put('{url}')\n");
    let once = format!("ITEMS = '{url}'\na = get(ITEMS)\nb = put(ITEMS)\n");
    assert_eq!(
        kinds(&[change("a.py", "", &twice)], "", 2),
        ["a value again"]
    );
    assert_eq!(kinds(&[change("a.py", "", &once)], "", 2), NONE);
    assert_eq!(kinds(&[change("tests/a_test.py", "", &twice)], "", 2), NONE);
    let number = "a = b * 86400\nc = d * 86400\ne = f + 86400\n";
    assert_eq!(
        kinds(&[change("a.py", "", number)], "", 2),
        ["a value again"]
    );
}

#[test]
fn what_stands_behind_a_go_field_cannot_have_a_name() {
    let field = |behind: &str| format!("\tOwner string {behind}\n");
    let two = |behind: &str| {
        let one = field(behind);
        format!("package a\n\ntype A struct {{\n{one}}}\n\ntype B struct {{\n\tID int\n{one}}}\n")
    };
    let tag = two("`json:\"ownerName\" gorm:\"column:owner_name;index\"`");
    assert_eq!(kinds(&[change("a.go", "", &tag)], "", 2), NONE);
    let text = "package a\n\nfunc A() error {\n\treturn wrap(\"failed to read the owner: %w\")\n}\n\nfunc B() error {\n\treturn wrap(\"failed to read the owner: %w\")\n}\n";
    assert_eq!(kinds(&[change("a.go", "", text)], "", 2), ["a value again"]);
}

#[test]
fn a_block_is_copied_when_it_stands_twice_and_moved_when_it_went_from_where_it_was() {
    use std::fmt::Write as _;
    let mut block = String::new();
    for n in 0..9 {
        let _ = writeln!(block, "    total_{n} = weigh(item_{n})");
    }
    let both = format!("def one():\n{block}\ndef two():\n{block}");
    assert_eq!(kinds(&[change("a.py", "", &both)], "", 2), ["copied"]);
    let moved = [change("a.py", &block, ""), change("b.py", "", &block)];
    assert_eq!(kinds(&moved, "", 1), NONE);
}

#[test]
fn tests_that_differ_in_their_values_are_one_table() {
    let test = |name: &str, n: u8| {
        format!("def test_{name}():\n    got = add({n}, 2)\n    assert got == {n}\n\n")
    };
    let three: String = [("a", 1), ("b", 2), ("c", 3)]
        .map(|(name, n)| test(name, n))
        .concat();
    assert_eq!(
        kinds(&[change("test_a.py", "", &three)], "", 2),
        ["tests alike"]
    );
    let two = test("a", 1) + &test("b", 2);
    assert_eq!(kinds(&[change("test_a.py", "", &two)], "", 2), NONE);
}

#[test]
fn marks_that_people_make_too_count_only_together() {
    let one = "The parser is robust and reads each line once.\n";
    assert_eq!(kinds(&[change("a.md", "x", one)], "", 2), NONE);
    let many =
        "The parser is robust, ensuring that nothing is lost.\nMoreover, it serves as a guard.\n";
    assert_ne!(kinds(&[change("a.md", "x", many)], "", 2), NONE);
    let quoted =
        "Never write `robust`, `seamless` or `crucial`.\n```\nMoreover, robust, seamless\n```\n";
    assert_eq!(kinds(&[change("a.md", "x", quoted)], "", 2), NONE);
    assert_ne!(words::of_a_message("Fix it \u{2014} at last").len(), 0);
    assert_eq!(
        words::of_a_message("Fix the reader of empty lines").len(),
        0
    );
}

#[test]
fn what_a_program_wrote_is_held_to_no_rule_on_writing_and_still_holds_no_key() {
    let table = "a = b * 86400\nc = d * 86400\ne = f + 86400\n";
    let key = format!("var k = \"{}{}\"\n", "AKIA", "ABCDEFGHIJKLMNOP");
    for mark in [
        "// Code generated by parsergen -o p.go p.y. DO NOT EDIT.\n\n",
        "/* @generated by a schema */\n",
    ] {
        let made = |rest: &str| {
            kinds(
                &[change("parser/p.go", "", &format!("{mark}{rest}"))],
                "",
                2,
            )
        };
        assert_eq!(made(table), NONE, "{mark}");
        assert_eq!(made(&key), ["secret"], "{mark}");
    }
    let by_hand = format!("package p\n\n{table}");
    assert_eq!(
        kinds(&[change("parser/p.go", "", &by_hand)], "", 2),
        ["a value again"]
    );
}

#[test]
fn a_key_never_goes_in() {
    let key = format!("K = '{}{}'\n", "AKIA", "ABCDEFGHIJKLMNOP");
    assert_eq!(kinds(&[change("a.py", "", &key)], "", 2), ["secret"]);
}

#[test]
fn the_tests_at_the_end_of_a_rust_file_are_tests() {
    let table = "    fn sizes() {\n        f(4096);\n        g(4096);\n        let a = h(4096);\n        k(a);\n        f(4096);\n    }\n";
    let product = format!("mod shop {{\n{table}}}\n");
    let tests = format!("fn f() {{}}\n\n#[cfg(test)]\nmod tests {{\n{table}}}\n");
    assert_eq!(
        kinds(&[change("a.rs", "", &product)], "", 2),
        ["a value again"]
    );
    assert_eq!(kinds(&[change("a.rs", "", &tests)], "", 2), NONE);
}

#[test]
fn rows_with_other_words_are_no_copy() {
    let rows = |word: &str| -> String {
        let row =
            |n: usize| format!("    mark(\n        '{word}{n}',\n        together,\n    ),\n");
        (0..4).map(row).collect()
    };
    let table = |other: &str| format!("rows = [\n{}    spare,\n{}]\n", rows("a"), rows(other));
    assert_eq!(kinds(&[change("a.py", "", &table("a"))], "", 2), ["copied"]);
    assert_eq!(kinds(&[change("a.py", "", &table("b"))], "", 2), NONE);
}

#[test]
fn a_file_is_told_of_when_a_change_makes_it_too_large_and_not_after_that() {
    let lines = |n: usize| "f();\n".repeat(n);
    for (path, before, after, kind) in [
        ("a.ts", lines(1500), lines(1601), Some("long file")),
        ("a.ts", lines(1601), lines(1700), None),
        ("a.ts", lines(1), lines(1600), None),
        ("tests/a.ts", lines(1), lines(1601), None),
        (
            "a.json",
            String::new(),
            "7".repeat(1024 * 1025),
            Some("large file"),
        ),
        (
            "a.json",
            "7".repeat(1024 * 1025),
            "7".repeat(1024 * 1026),
            None,
        ),
    ] {
        let found = kinds(&[change(path, &before, &after)], "", 2);
        let sizes = found.iter().filter(|kind| kind.ends_with(" file"));
        assert_eq!(sizes.copied().next(), kind, "{path} {}", after.len());
    }
}
