//! The syntax tree that PowerShell's parser returned.

use super::parser::{Node, Parsed};

pub struct Tree<'a> {
    nodes: &'a [Node],
    children: Vec<Vec<usize>>,
    text: Vec<u16>,
}

impl<'a> Tree<'a> {
    pub fn new(parsed: &'a Parsed, text: &str) -> Self {
        let mut children = vec![Vec::new(); parsed.nodes.len()];
        for (i, node) in parsed.nodes.iter().enumerate() {
            if let Some(list) = usize::try_from(node.0)
                .ok()
                .and_then(|p| children.get_mut(p))
            {
                list.push(i);
            }
        }
        for list in &mut children {
            list.sort_by_key(|&i| parsed.nodes[i].2);
        }
        Self {
            nodes: &parsed.nodes,
            children,
            text: text.encode_utf16().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The class of a part, without `Ast`.
    pub fn kind(&self, i: usize) -> &str {
        self.nodes[i].1.trim_end_matches("Ast")
    }
    pub fn name(&self, i: usize) -> &str {
        &self.nodes[i].4
    }
    pub fn detail(&self, i: usize) -> &str {
        &self.nodes[i].5
    }
    pub fn children(&self, i: usize) -> &[usize] {
        &self.children[i]
    }
    pub fn span(&self, i: usize) -> (usize, usize) {
        (self.nodes[i].2, self.nodes[i].3)
    }
    pub fn slice(&self, from: usize, to: usize) -> Option<String> {
        self.text.get(from..to).map(String::from_utf16_lossy)
    }
    /// How a part is written.
    pub fn text(&self, i: usize) -> String {
        let (from, to) = self.span(i);
        self.slice(from, to).unwrap_or_default()
    }

    /// Does this part, or anything in it, fulfil the condition?
    pub fn any(&self, i: usize, is: &dyn Fn(&Self, usize) -> bool) -> bool {
        is(self, i) || self.children[i].iter().any(|&child| self.any(child, is))
    }
}
