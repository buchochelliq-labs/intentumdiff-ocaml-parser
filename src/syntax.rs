//! The tree of a file that the OCaml grammar reads without an error.
//!
//! The grammar says where a definition, a branch or a statement begins and ends; the text comes
//! from the tokens of [`crate::lex`], so layout and comments never become content. Every token of
//! a node ends up in the label of exactly one node, except the ones that the tree already says,
//! such as the `;` between two statements ([`implied`]). So two files with the same tree have
//! the same code.

use crate::{canonical, classify, line_node, stable_hash, Token};
use intentumdiff_plugin_sdk::tree::{SemanticNode, SemanticNodeBuilder};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

/// Code without statements inside stays one node up to this many tokens. Longer code is split
/// into its parts, so that a change in a long list or type names the entry and not the whole.
/// Counted in tokens and not in lines: a file laid out again keeps its tree.
const MAX_LEAF_TOKENS: usize = 24;

/// Containers inside containers. What is nested deeper stays one node, with all of its text: the
/// engine reads two JSON levels for each node, and every reader takes 128.
const MAX_NESTING: usize = 48;

/// What holds statements, cases or fields. It is split however short it is.
const STRUCTURE: &[&str] = &[
    "let_expression", "sequence_expression", "if_expression", "then_clause", "else_clause", "match_expression",
    "function_expression", "try_expression", "while_expression", "for_expression", "do_clause",
    "object_expression", "class_body_type", "structure", "signature", "record_declaration",
];

fn is_structure(node: Node<'_>) -> bool {
    match node.kind() {
        // `begin … end`
        "parenthesized_expression" => node.child(0).is_some_and(|open| open.kind() == "begin"),
        // `Circle of float | Square of float`, and not a list of names such as `Yes | No`.
        "variant_declaration" => code_children(node).iter().any(|constructor| constructor.child_count() > 1),
        kind => STRUCTURE.contains(&kind),
    }
}

/// Whether `token` says nothing about a `parent` that its type and its children do not.
fn implied(parent: &str, token: &str) -> bool {
    match parent {
        "parenthesized_expression" => matches!(token, "(" | ")" | "begin" | "end"),
        "if_expression" => token == "if",
        "then_clause" => token == "then",
        "else_clause" => token == "else",
        "match_expression" => matches!(token, "match" | "with" | "|"),
        "function_expression" => matches!(token, "function" | "|"),
        "try_expression" => matches!(token, "try" | "with" | "|"),
        "while_expression" => token == "while",
        "for_expression" => token == "for",
        "do_clause" => matches!(token, "do" | "done"),
        "fun_expression" => matches!(token, "fun" | "->"),
        "list_expression" => matches!(token, "[" | "]" | ";"),
        "array_expression" => matches!(token, "[|" | "|]" | ";"),
        "record_expression" | "record_declaration" => matches!(token, "{" | "}" | ";"),
        "variant_declaration" => token == "|",
        "tuple_expression" => token == ",",
        "structure" => matches!(token, "struct" | "end" | ";;"),
        "signature" => matches!(token, "sig" | "end" | ";;"),
        "compilation_unit" => token == ";;",
        "object_expression" | "class_body_type" => matches!(token, "object" | "end"),
        "let_expression" => token == "in",
        "sequence_expression" => token == ";",
        _ => false,
    }
}

struct Part {
    node_type: String,
    label: String,
    span: [u32; 4],
    children: Vec<Part>,
}

impl Part {
    fn into_semantic(self, id: String) -> SemanticNode {
        let children: Vec<SemanticNode> = self
            .children
            .into_iter()
            .enumerate()
            .map(|(index, child)| child.into_semantic(format!("{id}.{index}")))
            .collect();
        let hash = stable_hash(&self.node_type, &self.label, &children);
        let [start_line, start_col, end_line, end_col] = self.span;
        SemanticNodeBuilder::new(&id, &self.node_type, &self.label, start_line, start_col, end_line, end_col, hash)
            .children(children)
            .build()
    }

    fn from_semantic(node: SemanticNode) -> Self {
        let position = &node.position;
        Part {
            span: [position.start_line, position.start_col, position.end_line, position.end_col],
            node_type: node.node_type.to_string(),
            label: node.label.to_string(),
            children: node.children.into_iter().map(Part::from_semantic).collect(),
        }
    }

    fn is_statement(&self) -> bool {
        self.node_type == "ocaml_statement" && self.children.is_empty()
    }
}

/// The parts of the file under `root`, which has no syntax error.
pub(crate) fn definitions(root: Node<'_>, tokens: &[Token]) -> Vec<SemanticNode> {
    let tokens = &split_symbols(root, tokens);
    let reader = Reader { tokens, structured: structured(root) };
    let mut parts = Vec::new();
    reader.parts_from(root, 0, 0, &mut parts);
    parts.into_iter().enumerate().map(|(index, part)| part.into_semantic(format!("0.{index}"))).collect()
}

/// The tokens, with a run of symbols cut where the grammar starts a new node: `=!` in
/// `let x =!r` is an `=` and a `!`. Otherwise the `!` would be in no node.
fn split_symbols(root: Node<'_>, tokens: &[Token]) -> Vec<Token> {
    let mut starts = HashSet::new();
    let mut cursor = root.walk();
    'tree: loop {
        let start = cursor.node().start_position();
        starts.insert((start.row as u32, start.column as u32));
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'tree;
                }
            }
        }
    }
    // Not a literal: `{|->|}` is one token whatever is in it.
    let is_symbols = |text: &str| {
        !(text.starts_with('{') && text.ends_with('}'))
            && text.bytes().all(|byte| byte.is_ascii_punctuation() && byte != b'"' && byte != b'\'')
    };
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let mut from = 0;
        if is_symbols(&token.text) {
            for cut in 1..token.text.len() {
                if starts.contains(&(token.line, token.col + cut as u32)) {
                    out.push(part_of(token, from..cut));
                    from = cut;
                }
            }
        }
        out.push(if from == 0 { token.clone() } else { part_of(token, from..token.text.len()) });
    }
    out
}

/// The bytes `range` of a token on one line.
fn part_of(token: &Token, range: Range<usize>) -> Token {
    Token {
        col: token.col + range.start as u32,
        end_col: token.col + range.end as u32,
        text: token.text[range].to_string(),
        ..token.clone()
    }
}

/// The nodes that are a structure or have one inside.
fn structured(root: Node<'_>) -> HashSet<usize> {
    let mut found = HashSet::new();
    let mut path = vec![root.id()];
    let mut cursor = root.walk();
    loop {
        if is_structure(cursor.node()) {
            // Whatever is above a node found before is there already.
            for id in path.iter().rev() {
                if !found.insert(*id) {
                    break;
                }
            }
        }
        if cursor.goto_first_child() {
            path.push(cursor.node().id());
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                *path.last_mut().expect("a node") = cursor.node().id();
                break;
            }
            path.pop();
            if !cursor.goto_parent() {
                return found;
            }
        }
    }
}

fn code_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).filter(|child| child.kind() != "comment").collect()
}

fn is_parameter(node: &Node<'_>) -> bool {
    matches!(node.kind(), "parameter" | "abstract_type")
}

/// `let f x = …`, `let f = fun x -> …` and `let f = function …`.
fn is_function(binding: Node<'_>) -> bool {
    let is_lambda = |body: Node<'_>| matches!(body.kind(), "fun_expression" | "function_expression");
    code_children(binding).iter().any(is_parameter) || binding.child_by_field_name("body").is_some_and(is_lambda)
}

struct Reader<'a> {
    tokens: &'a [Token],
    structured: HashSet<usize>,
}

impl Reader<'_> {
    /// The tokens that start inside `node`.
    fn range(&self, node: Node<'_>) -> Range<usize> {
        let index = |point: tree_sitter::Point| {
            self.tokens.partition_point(|token| (token.line as usize, token.col as usize) < (point.row, point.column))
        };
        index(node.start_position())..index(node.end_position())
    }

    fn leaf(&self, node_type: &str, range: Range<usize>) -> Option<Part> {
        let tokens = &self.tokens[range];
        let (first, last) = (tokens.first()?, tokens.last()?);
        Some(Part {
            node_type: node_type.to_string(),
            label: canonical(tokens),
            span: [first.line, first.col, last.end_line, last.end_col],
            children: Vec::new(),
        })
    }

    fn container(&self, node_type: &str, label: &str, range: Range<usize>, children: Vec<Part>) -> Option<Part> {
        let mut part = self.leaf(node_type, range)?;
        part.label = label.to_string();
        part.children = children;
        Some(part)
    }

    fn is_leaf(&self, node: Node<'_>, depth: usize) -> bool {
        depth >= MAX_NESTING
            || !self.structured.contains(&node.id())
                && (self.range(node).len() <= MAX_LEAF_TOKENS || node.named_child_count() == 0)
    }

    /// The parts of the children of `node`, from the token `from` on. Tokens between them that
    /// the tree does not imply become a part of their own.
    fn parts_from(&self, node: Node<'_>, from: usize, depth: usize, out: &mut Vec<Part>) {
        let end = self.range(node).end;
        let mut next = from.max(self.range(node).start);
        // Tokens that belong to no part yet.
        let mut loose = next;
        for child in code_children(node) {
            let range = self.range(child);
            if range.start < next || range.is_empty() {
                continue;
            }
            if child.is_named() {
                out.extend(self.leaf("ocaml_statement", loose..range.start));
                self.parts(child, depth, out);
                loose = range.end;
            } else if range.len() == 1 && implied(node.kind(), &self.tokens[range.start].text) {
                out.extend(self.leaf("ocaml_statement", loose..range.start));
                loose = range.end;
            }
            next = range.end;
        }
        out.extend(self.leaf("ocaml_statement", loose..end));
    }

    /// `node` as parts. `let a = 1 in b; c` is three of them, side by side.
    fn parts(&self, mut node: Node<'_>, depth: usize, out: &mut Vec<Part>) {
        while depth < MAX_NESTING && matches!(node.kind(), "let_expression" | "sequence_expression") {
            let children = code_children(node);
            let Some(last) = children.iter().rposition(|child| child.is_named()) else { break };
            let mut loose = self.range(node).start;
            for child in &children[..last] {
                let range = self.range(*child);
                if child.is_named() || range.len() == 1 && implied(node.kind(), &self.tokens[range.start].text) {
                    out.extend(self.leaf("ocaml_statement", loose..range.start));
                    loose = range.end;
                }
                if child.is_named() {
                    self.parts(*child, depth + 1, out);
                }
            }
            let range = self.range(children[last]);
            out.extend(self.leaf("ocaml_statement", loose..range.start));
            // Only a `;` can follow the last statement.
            debug_assert!(self.tokens[range.end..self.range(node).end].iter().all(|token| token.text == ";"));
            node = children[last];
        }
        match node.kind() {
            "value_definition" => self.values(node, depth, out),
            "type_definition" | "module_definition" | "module_type_definition" | "class_definition"
            | "class_type_definition" => self.declarations(node, depth, out),
            "expression_item" if !self.is_leaf(node, depth) => self.parts_from(node, 0, depth, out),
            "external" | "open_module" | "include_module" | "include_module_type" | "value_specification"
                if self.is_leaf(node, depth) || matches!(node.kind(), "external" | "value_specification") =>
            {
                out.extend(line_node("", &self.tokens[self.range(node)]).map(Part::from_semantic));
            }
            "method_definition" => out.extend(self.method(node, depth)),
            "field_declaration" => out.extend(self.member("record_field", "field_name", node, depth)),
            "constructor_declaration" => out.extend(self.member("variant_constructor", "constructor_name", node, depth)),
            _ => out.extend(self.part(node, depth)),
        }
    }

    fn part(&self, node: Node<'_>, depth: usize) -> Option<Part> {
        let (kind, range) = (node.kind(), self.range(node));
        if self.is_leaf(node, depth) && kind != "match_case" {
            return self.leaf("ocaml_statement", range);
        }
        let (mut from, mut label) = (range.start, kind.to_string());
        if kind == "match_case" {
            // `Some x when x > 0 -> …` goes by its pattern.
            let arrow = code_children(node).into_iter().find(|child| child.kind() == "->").map(|child| self.range(child));
            if let Some(arrow) = arrow {
                label = canonical(&self.tokens[range.start..arrow.start]);
                from = arrow.end;
            }
        } else if kind == "parenthesized_expression" && self.tokens[range.start].text == "begin" {
            label = "begin … end".to_string();
        }
        let mut children = Vec::new();
        self.parts_from(node, from, depth + 1, &mut children);
        self.container(kind, &label, range, children)
    }

    /// The code of a body as one part: a leaf when it is one plain expression.
    fn body(&self, node_type: &str, node: Node<'_>, depth: usize) -> Option<Part> {
        let mut children = Vec::new();
        self.parts(node, depth + 1, &mut children);
        if let [only] = children.as_mut_slice() {
            if only.is_statement() {
                only.node_type = node_type.to_string();
                return children.pop();
            }
        }
        self.container(node_type, node_type, self.range(node), children)
    }

    /// `let a = … and b = …`: a part for each binding.
    fn values(&self, node: Node<'_>, depth: usize, out: &mut Vec<Part>) {
        let mut before = self.range(node).start;
        let mut recursive = false;
        for binding in code_children(node).into_iter().filter(|child| child.kind() == "let_binding") {
            let range = self.range(binding);
            // `let rec`, `and`, `let*`, `let%lwt`
            let keywords = before..range.start;
            before = range.end;
            recursive |= self.tokens[keywords.clone()].iter().any(|token| token.text == "rec");
            let pattern = binding.child_by_field_name("pattern").map_or(range.start..range.start, |name| self.range(name));
            let body = binding.child_by_field_name("body");
            if pattern.len() == 1 && self.tokens[pattern.start].is_ident() {
                let node_type = match (is_function(binding), recursive) {
                    (true, _) => "function_definition",
                    (false, true) => "recursive_value",
                    (false, false) => "value",
                };
                out.extend(self.binding(node_type, keywords, pattern.start, binding, body, depth));
                continue;
            }
            // `let () = …` and `let (a, b) = …` bind no name that could stand for them.
            let whole = keywords.start..range.end;
            let Some(body) = body.filter(|body| !self.is_leaf(*body, depth)) else {
                out.extend(self.leaf("ocaml_statement", whole));
                continue;
            };
            let code = self.range(body);
            let mut children = Vec::new();
            self.parts(body, depth + 1, &mut children);
            children.extend(self.leaf("ocaml_statement", code.end..range.end));
            let head = canonical(&self.tokens[keywords.start..code.start]);
            out.extend(self.container("ocaml_statement", &head, whole, children));
        }
    }

    /// The definition `node` of the name at `name`, whose keywords are `keywords`.
    fn binding(
        &self,
        node_type: &str,
        keywords: Range<usize>,
        name: usize,
        node: Node<'_>,
        body: Option<Node<'_>>,
        depth: usize,
    ) -> Option<Part> {
        let mut children = Vec::new();
        let range = self.range(node);
        // What the node type says.
        let said = |token: &Token| {
            matches!(token.text.as_str(), "let" | "method") || token.text == "rec" && node_type == "recursive_value"
        };
        let unsaid: Vec<usize> = keywords.filter(|index| !said(&self.tokens[*index])).collect();
        if let (Some(first), Some(last)) = (unsaid.first(), unsaid.last()) {
            let modifiers: Vec<Token> = unsaid.iter().map(|index| self.tokens[*index].clone()).collect();
            children.extend(self.container("declaration_modifiers", &canonical(&modifiers), *first..last + 1, Vec::new()));
        }
        let mut head = name + 1;
        let parameters: Vec<_> = code_children(node).into_iter().filter(is_parameter).map(|child| self.range(child)).collect();
        if let (Some(first), Some(last)) = (parameters.first(), parameters.last()) {
            if first.start == head {
                head = last.end;
                let list = first.start..last.end;
                let each = parameters.into_iter().filter_map(|range| self.leaf("parameter", range)).collect();
                children.extend(self.container("parameters", "parameters", list, each));
            }
        }
        if let Some(body) = body {
            let code = self.range(body);
            let equals = code.start > head && self.tokens[code.start - 1].text == "=";
            children.extend(self.leaf("value_head", head..code.start.max(head) - usize::from(equals)));
            children.extend(self.body("value_body", body, depth));
            children.extend(self.leaf("ocaml_statement", code.end..range.end));
        } else {
            children.extend(self.leaf("value_head", head..range.end));
        }
        self.container(node_type, &self.tokens[name].text, name..name + 1, children)
    }

    fn method(&self, node: Node<'_>, depth: usize) -> Option<Part> {
        let range = self.range(node);
        let children = code_children(node);
        let name = children.iter().find(|child| child.kind() == "method_name").map(|child| self.range(*child).start);
        let equals = children.iter().position(|child| child.kind() == "=");
        match (name, equals.and_then(|equals| children.get(equals + 1))) {
            (Some(name), Some(body)) => {
                self.binding("method_definition", range.start..name, name, node, Some(*body), depth)
            }
            _ => self.part(node, depth),
        }
    }

    /// A field of a record or a constructor of a variant, under its name.
    fn member(&self, node_type: &str, name_kind: &str, node: Node<'_>, depth: usize) -> Option<Part> {
        let range = self.range(node);
        let name = code_children(node).into_iter().find(|child| child.kind() == name_kind).map(|child| self.range(child));
        let Some(name) = name.filter(|name| name.len() == 1) else { return self.part(node, depth) };
        let mut children = Vec::new();
        children.extend(self.leaf("declaration_modifiers", range.start..name.start));
        if self.is_leaf(node, depth) {
            children.extend(self.leaf("declaration_body", name.end..range.end));
        } else {
            self.parts_from(node, name.end, depth + 1, &mut children);
        }
        self.container(node_type, &self.tokens[name.start].text, name, children)
    }

    /// `type`, `module` and `class`: a part for each binding.
    fn declarations(&self, node: Node<'_>, depth: usize, out: &mut Vec<Part>) {
        let children = code_children(node);
        let bindings: Vec<_> = children.iter().filter(|child| child.kind().ends_with("_binding")).copied().collect();
        // `module type S = …` has its parts in the definition itself.
        let bindings = if bindings.is_empty() { vec![node] } else { bindings };
        let keywords_of_all: Vec<Token> = if bindings[0].id() == node.id() {
            Vec::new()
        } else {
            let first = self.range(node).start;
            self.tokens[first..self.range(bindings[0]).start].to_vec()
        };
        let mut before = self.range(node).start;
        for binding in bindings {
            let range = self.range(binding);
            let whole = before.min(range.start)..range.end;
            let joined = self.tokens[before..].first().is_some_and(|token| token.text == "and");
            before = range.end;
            out.extend(self.declaration(binding, whole, joined.then_some(&keywords_of_all), depth));
        }
        out.extend(self.leaf("ocaml_statement", before..self.range(node).end));
    }

    /// The declaration in the tokens `whole`, of which `node` is the part after the keywords.
    /// `joined` is for one that follows an `and`: the keywords of the first.
    fn declaration(&self, node: Node<'_>, whole: Range<usize>, joined: Option<&Vec<Token>>, depth: usize) -> Option<Part> {
        // Read `and b = …` as `type b = …`, with the `and` as a modifier.
        let own = &self.tokens[whole.clone()];
        let (tokens, shift) = match joined {
            Some(keywords) => {
                let keywords: Vec<Token> =
                    keywords.iter().filter(|token| matches!(token.text.as_str(), "module" | "class" | "type")).cloned().collect();
                let shift = keywords.len() as isize - 1;
                ([keywords.as_slice(), &own[1..]].concat(), shift)
            }
            None => (own.to_vec(), 0),
        };
        let mut part = if self.is_leaf(node, depth) {
            line_node("", &tokens).map(Part::from_semantic)?
        } else {
            let Some(declared) = classify(&tokens) else { return self.part(node, depth) };
            let name = (whole.start as isize + declared.name as isize - shift) as usize;
            let modifiers = (whole.start as isize + declared.modifiers_from as isize - shift) as usize;
            // The body is what is left from the first part with something inside.
            let body = code_children(node)
                .into_iter()
                .find(|child| self.range(*child).start > name && !self.is_leaf(*child, depth))
                .map_or(whole.end, |child| self.range(child).start);
            let mut children = Vec::new();
            children.extend(self.leaf("declaration_modifiers", modifiers..name));
            let head = name + 1..body;
            let equals = head.end > head.start && self.tokens[head.end - 1].text == "=";
            children.extend(self.leaf("value_head", head.start..head.end - usize::from(equals)));
            let mut code = Vec::new();
            self.parts_from(node, body, depth + 2, &mut code);
            children.extend(self.container("declaration_body", "declaration_body", body..whole.end, code));
            self.container(declared.node_type, &self.tokens[name].text, name..name + 1, children)?
        };
        if joined.is_some() {
            part.children.insert(0, self.leaf("declaration_modifiers", whole.start..whole.start + 1)?);
        }
        Some(part)
    }
}
