//! Syntax highlighting with Rouge's short CSS classes, so theme colours work.

use std::sync::LazyLock;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};
use syntect::util::LinesWithEndings;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

/// Most specific first: the first prefix that matches any scope on the stack wins.
static CLASSES: LazyLock<Vec<(Scope, &str)>> = LazyLock::new(|| {
    [
        ("comment.block", "cm"),
        ("comment", "c1"),
        ("constant.character.escape", "se"),
        ("string.quoted.single", "s1"),
        ("string.quoted.double", "s2"),
        ("string.regexp", "sr"),
        ("string", "s"),
        ("constant.numeric", "mi"),
        ("constant.language", "kc"),
        ("entity.name.function", "nf"),
        ("entity.name.class", "nc"),
        ("entity.name.type", "nc"),
        ("entity.name.tag", "nt"),
        ("entity.other.attribute-name", "na"),
        ("entity.name", "nn"),
        ("support.function", "nb"),
        ("support.type.property-name", "na"),
        ("support", "nb"),
        ("keyword.operator", "o"),
        ("keyword.control.import", "kn"),
        ("keyword", "k"),
        ("storage.type", "kd"),
        ("storage", "k"),
        ("variable.language", "bp"),
        ("variable.function", "nf"),
        ("variable.parameter", "n"),
        ("variable", "nv"),
        ("punctuation", "p"),
    ]
    .into_iter()
    .map(|(s, c)| (Scope::new(s).unwrap(), c))
    .collect()
});

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn tokens(code: &str, lang: &str) -> String {
    let token = match lang {
        "shell" | "console" | "zsh" => "sh",
        "jsonc" | "json5" => "json",
        "ts" | "typescript" | "jsx" | "tsx" | "mjs" => "js",
        "scss" | "sass" | "less" => "css",
        "vue" | "svelte" | "liquid" => "html",
        "golang" => "go",
        "plaintext" | "text" | "plain" | "txt" => return escape(code),
        l => l,
    };
    let Some(syntax) = SYNTAXES.find_syntax_by_token(token) else { return escape(code) };
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut runs: Vec<(Option<&str>, String)> = vec![];
    for line in LinesWithEndings::from(code) {
        let Ok(ops) = state.parse_line(line, &SYNTAXES) else { return escape(code) };
        let mut pos = 0;
        for (at, op) in ops {
            push(&mut runs, class(&stack), &line[pos..at]);
            pos = at;
            if stack.apply(&op).is_err() {
                return escape(code);
            }
        }
        push(&mut runs, class(&stack), &line[pos..]);
    }
    runs.into_iter()
        .map(|(class, text)| match class {
            Some(c) if !text.trim().is_empty() => format!("<span class=\"{c}\">{}</span>", escape(&text)),
            _ => escape(&text),
        })
        .collect()
}

fn class(stack: &ScopeStack) -> Option<&'static str> {
    for scope in stack.scopes.iter().rev() {
        // Quotes and delimiters take the colour of what they delimit.
        if let Some((_, c)) = CLASSES.iter().find(|(p, _)| p.is_prefix_of(*scope)) {
            if *c != "p" || !stack.scopes.iter().any(|s| CLASSES[..7].iter().any(|(p, _)| p.is_prefix_of(*s))) {
                return Some(c);
            }
        }
    }
    None
}

fn push(runs: &mut Vec<(Option<&'static str>, String)>, class: Option<&'static str>, text: &str) {
    if text.is_empty() {
        return;
    }
    match runs.last_mut() {
        Some((c, t)) if *c == class => t.push_str(text),
        _ => runs.push((class, text.to_string())),
    }
}

/// `{% highlight lang %}` output.
pub fn figure(code: &str, lang: &str, options: &str) -> String {
    let code = code.trim_matches(['\n', '\r']);
    let body = tokens(code, lang);
    let body = if options.split_whitespace().any(|o| o.starts_with("linenos")) {
        let n = code.lines().count().max(1);
        let numbers = (1..=n).map(|i| format!("{i}\n")).collect::<String>();
        format!("<table class=\"rouge-table\"><tbody><tr><td class=\"gutter gl\"><pre class=\"lineno\">{numbers}</pre></td><td class=\"code\"><pre>{body}\n</pre></td></tr></tbody></table>")
    } else {
        body
    };
    let class = lang.replace('+', "-");
    format!("<figure class=\"highlight\"><pre><code class=\"language-{class}\" data-lang=\"{lang}\">{body}</code></pre></figure>")
}
