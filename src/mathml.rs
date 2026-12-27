use crate::model::{clean_text, Block};
use roxmltree::{Document, Node};

/// Parse a MathML XML fragment into a `Block::Math`.
pub fn parse_mathml(xml: &str, block_mode: bool) -> Block {
    let wrapped;
    let src = if xml.contains("xmlns") {
        xml
    } else {
        wrapped = xml.to_string();
        &wrapped
    };
    let Ok(doc) = Document::parse(src) else {
        let plain = clean_text(&strip_tags(xml));
        return Block::Math {
            display_text: plain.clone(),
            linear_text: plain,
            latex: None,
            block_mode,
        };
    };
    let root = doc.root_element();
    let latex = find_latex_annotation(root);
    let linear = clean_text(&render_linear(root));
    let display = if block_mode {
        render_box(root)
            .into_iter()
            .map(|l| l.trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        linear.clone()
    };
    let display_text = if display.trim().is_empty() {
        linear.clone()
    } else {
        display
    };
    Block::Math {
        display_text,
        linear_text: linear,
        latex,
        block_mode,
    }
}

fn find_latex_annotation(node: Node) -> Option<String> {
    for desc in node.descendants() {
        if desc.tag_name().name() == "annotation" {
            let enc = desc
                .attribute("encoding")
                .unwrap_or("")
                .to_ascii_lowercase();
            if enc.contains("tex") || enc.contains("latex") {
                let text = desc.text().unwrap_or("").trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

fn child_elems<'a, 'input>(node: Node<'a, 'input>) -> Vec<Node<'a, 'input>> {
    node.children().filter(|c| c.is_element()).collect()
}

fn render_linear(node: Node) -> String {
    let tag = node.tag_name().name();
    match tag {
        "annotation" | "annotation-xml" => String::new(),
        "mi" | "mn" | "mo" | "mtext" | "ms" => map_symbols(node.text().unwrap_or("").trim()),
        "mspace" => " ".to_string(),
        "math" | "mrow" | "mstyle" | "mpadded" | "mphantom" | "semantics" | "maction" => {
            child_elems(node)
                .into_iter()
                .filter(|c| {
                    c.tag_name().name() != "annotation" && c.tag_name().name() != "annotation-xml"
                })
                .map(render_linear)
                .collect::<Vec<_>>()
                .join("")
        }
        "mfrac" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                format!("({})/({})", render_linear(ch[0]), render_linear(ch[1]))
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "msqrt" => {
            let inner: String = child_elems(node).into_iter().map(render_linear).collect();
            format!("√({inner})")
        }
        "mroot" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                format!(
                    "{}√({})",
                    to_superscript(&render_linear(ch[1])),
                    render_linear(ch[0])
                )
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "msup" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                format!(
                    "{}{}",
                    render_linear(ch[0]),
                    to_superscript(&render_linear(ch[1]))
                )
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "msub" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                format!(
                    "{}{}",
                    render_linear(ch[0]),
                    to_subscript(&render_linear(ch[1]))
                )
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "msubsup" => {
            let ch = child_elems(node);
            if ch.len() >= 3 {
                format!(
                    "{}{}{}",
                    render_linear(ch[0]),
                    to_subscript(&render_linear(ch[1])),
                    to_superscript(&render_linear(ch[2]))
                )
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "munder" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                format!("{} {}", render_linear(ch[0]), render_linear(ch[1]))
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "mover" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                let over = render_linear(ch[1]);
                let base = render_linear(ch[0]);
                if matches!(over.trim(), "¯" | "−" | "-") {
                    format!("{base}̄")
                } else if over.trim() == "^" {
                    format!("{base}̂")
                } else {
                    format!("{base}^{over}")
                }
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "munderover" => {
            let ch = child_elems(node);
            if ch.len() >= 3 {
                format!(
                    "{}({}..{})",
                    render_linear(ch[0]),
                    render_linear(ch[1]),
                    render_linear(ch[2])
                )
            } else {
                ch.into_iter().map(render_linear).collect()
            }
        }
        "mfenced" => {
            let open = node.attribute("open").unwrap_or("(");
            let close = node.attribute("close").unwrap_or(")");
            let sep = node.attribute("separators").unwrap_or(",");
            let inner = child_elems(node)
                .into_iter()
                .map(render_linear)
                .collect::<Vec<_>>()
                .join(sep);
            format!("{open}{inner}{close}")
        }
        "mtable" => {
            let rows = child_elems(node)
                .into_iter()
                .map(|r| {
                    child_elems(r)
                        .into_iter()
                        .map(render_linear)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .collect::<Vec<_>>()
                .join("; ");
            format!("[{rows}]")
        }
        "mtr" | "mlabeledtr" => child_elems(node)
            .into_iter()
            .map(render_linear)
            .collect::<Vec<_>>()
            .join("  "),
        "mtd" => child_elems(node).into_iter().map(render_linear).collect(),
        _ => child_elems(node)
            .into_iter()
            .map(render_linear)
            .collect::<Vec<_>>()
            .join(""),
    }
}

/// Simple 2D box renderer for block-mode stacked fractions, radicals, and matrices.
fn render_box(node: Node) -> Vec<String> {
    let tag = node.tag_name().name();
    match tag {
        "mfrac" => {
            let ch = child_elems(node);
            if ch.len() >= 2 {
                let num = render_box(ch[0]);
                let den = render_box(ch[1]);
                let w = max_width(&num).max(max_width(&den)).max(1);
                let mut out = Vec::new();
                for l in num {
                    out.push(center(&l, w));
                }
                out.push("─".repeat(w));
                for l in den {
                    out.push(center(&l, w));
                }
                return out;
            }
        }
        "msqrt" => {
            let inner: String = child_elems(node).into_iter().map(render_linear).collect();
            let w = inner.chars().count();
            if w > 0 {
                return vec![format!(" {}", "─".repeat(w + 1)), format!("√{inner}")];
            }
        }
        "mtable" => {
            let rows: Vec<Vec<String>> = child_elems(node)
                .into_iter()
                .map(|r| {
                    child_elems(r)
                        .into_iter()
                        .map(|c| clean_text(&render_linear(c)))
                        .collect()
                })
                .collect();
            if !rows.is_empty() {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                let mut widths = vec![0usize; cols];
                for r in &rows {
                    for (i, cell) in r.iter().enumerate() {
                        widths[i] = widths[i].max(cell.chars().count());
                    }
                }
                let n = rows.len();
                return rows
                    .into_iter()
                    .enumerate()
                    .map(|(i, r)| {
                        let (l, rg) = if n == 1 {
                            ("[", "]")
                        } else if i == 0 {
                            ("⎡", "⎤")
                        } else if i == n - 1 {
                            ("⎣", "⎦")
                        } else {
                            ("⎢", "⎥")
                        };
                        let body = (0..cols)
                            .map(|c| {
                                let cell = r.get(c).map(String::as_str).unwrap_or("");
                                format!("{cell:>w$}", w = widths[c])
                            })
                            .collect::<Vec<_>>()
                            .join("  ");
                        format!("{l} {body} {rg}")
                    })
                    .collect();
            }
        }
        "math" | "mrow" | "semantics" | "mstyle" | "mpadded" => {
            let children: Vec<Node> = child_elems(node)
                .into_iter()
                .filter(|c| {
                    c.tag_name().name() != "annotation" && c.tag_name().name() != "annotation-xml"
                })
                .collect();
            if children.len() == 1 {
                return render_box(children[0]);
            }
            if !children.is_empty() {
                let boxes: Vec<Vec<String>> = children.into_iter().map(render_box).collect();
                if boxes.iter().any(|b| b.len() > 1) {
                    return hjoin(&boxes);
                }
            }
        }
        _ => {}
    }
    vec![render_linear(node)]
}

fn max_width(lines: &[String]) -> usize {
    lines.iter().map(|l| l.chars().count()).max().unwrap_or(0)
}

fn center(s: &str, width: usize) -> String {
    let w = s.chars().count();
    if w >= width {
        return s.to_string();
    }
    let left = (width - w) / 2;
    let right = width - w - left;
    format!("{}{s}{}", " ".repeat(left), " ".repeat(right))
}

fn hjoin(boxes: &[Vec<String>]) -> Vec<String> {
    let height = boxes.iter().map(|b| b.len()).max().unwrap_or(1);
    let mut out = vec![String::new(); height];
    for b in boxes {
        let bw = max_width(b);
        let pad_top = (height - b.len()) / 2;
        for (row, line) in out.iter_mut().enumerate() {
            if row >= pad_top && row - pad_top < b.len() {
                let s = &b[row - pad_top];
                let sw = s.chars().count();
                line.push_str(s);
                if sw < bw {
                    line.push_str(&" ".repeat(bw - sw));
                }
            } else {
                line.push_str(&" ".repeat(bw));
            }
        }
    }
    out
}

fn to_superscript(s: &str) -> String {
    let mut out = String::new();
    let mut all_ok = true;
    for ch in s.trim().chars() {
        let mapped = match ch {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            '+' => '⁺',
            '-' | '−' => '⁻',
            '=' => '⁼',
            '(' => '⁽',
            ')' => '⁾',
            'n' => 'ⁿ',
            'i' => 'ⁱ',
            _ => {
                all_ok = false;
                break;
            }
        };
        out.push(mapped);
    }
    if all_ok && !out.is_empty() {
        out
    } else if s.trim().len() == 1 {
        format!("^{}", s.trim())
    } else {
        format!("^({})", s.trim())
    }
}

fn to_subscript(s: &str) -> String {
    let mut out = String::new();
    let mut all_ok = true;
    for ch in s.trim().chars() {
        let mapped = match ch {
            '0' => '₀',
            '1' => '₁',
            '2' => '₂',
            '3' => '₃',
            '4' => '₄',
            '5' => '₅',
            '6' => '₆',
            '7' => '₇',
            '8' => '₈',
            '9' => '₉',
            '+' => '₊',
            '-' | '−' => '₋',
            '=' => '₌',
            '(' => '₍',
            ')' => '₎',
            'a' => 'ₐ',
            'e' => 'ₑ',
            'i' => 'ᵢ',
            'j' => 'ⱼ',
            'k' => 'ₖ',
            'n' => 'ₙ',
            'x' => 'ₓ',
            _ => {
                all_ok = false;
                break;
            }
        };
        out.push(mapped);
    }
    if all_ok && !out.is_empty() {
        out
    } else if s.trim().len() == 1 {
        format!("_{}", s.trim())
    } else {
        format!("_({})", s.trim())
    }
}

fn map_symbols(s: &str) -> String {
    match s {
        "-" => "−".to_string(),
        "*" => "·".to_string(),
        "alpha" => "α".to_string(),
        "beta" => "β".to_string(),
        "gamma" => "γ".to_string(),
        "delta" => "δ".to_string(),
        "pi" => "π".to_string(),
        "sigma" => "σ".to_string(),
        "theta" => "θ".to_string(),
        "lambda" => "λ".to_string(),
        "infty" => "∞".to_string(),
        _ => s.to_string(),
    }
}

fn strip_tags(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut in_tag = false;
    for ch in xml.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fraction_and_latex() {
        let xml = r#"<math display="block"><semantics><mfrac><mi>a</mi><mi>b</mi></mfrac><annotation encoding="application/x-tex">\frac{a}{b}</annotation></semantics></math>"#;
        let Block::Math {
            display_text,
            linear_text,
            latex,
            block_mode,
        } = parse_mathml(xml, true)
        else {
            panic!("expected math");
        };
        assert!(block_mode);
        assert_eq!(latex.as_deref(), Some(r"\frac{a}{b}"));
        assert!(linear_text.contains("(a)/(b)"));
        assert!(display_text.contains('─'));
    }

    #[test]
    fn parses_scripts() {
        let xml = r#"<math><msup><mi>x</mi><mn>2</mn></msup><mo>+</mo><msub><mi>y</mi><mn>1</mn></msub></math>"#;
        let Block::Math { linear_text, .. } = parse_mathml(xml, false) else {
            panic!("expected math");
        };
        assert_eq!(linear_text, "x²+y₁");
    }
}
