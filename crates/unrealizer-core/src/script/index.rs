//! A searchable index of classes from any mix of sources (stock packages,
//! a mod's `Classes/` folder, open editor buffers), with inheritance and
//! go-to-definition.

use std::collections::HashMap;
use std::sync::Arc;

use super::outline::{outline, ClassOutline, Member};
use super::source::ClassSource;

#[derive(Debug, Clone)]
pub struct ClassEntry {
    pub source: Arc<ClassSource>,
    pub outline: ClassOutline,
}

impl ClassEntry {
    pub fn name(&self) -> &str {
        self.outline.name.as_deref().unwrap_or(&self.source.class)
    }

    /// Parent class without its package qualifier.
    pub fn parent(&self) -> Option<&str> {
        self.outline
            .parent
            .as_deref()
            .map(|p| p.rsplit('.').next().unwrap_or(p))
    }
}

/// Where a symbol is defined.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// Index into [`ClassIndex::classes`].
    pub class: usize,
    pub line: usize,
    /// `None` when the symbol is the class itself.
    pub member: Option<Member>,
}

#[derive(Debug, Default, Clone)]
pub struct ClassIndex {
    classes: Vec<ClassEntry>,
    by_name: HashMap<String, usize>,
}

impl ClassIndex {
    pub fn classes(&self) -> &[ClassEntry] {
        &self.classes
    }

    pub fn len(&self) -> usize {
        self.classes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// Add (or replace, by class name) a class.
    pub fn insert(&mut self, source: ClassSource) -> usize {
        let outline = outline(&source.text, source.dialect);
        let entry = ClassEntry {
            source: Arc::new(source),
            outline,
        };
        let key = entry.name().to_ascii_lowercase();
        match self.by_name.get(&key) {
            Some(&i) => {
                self.classes[i] = entry;
                i
            }
            None => {
                self.classes.push(entry);
                self.by_name.insert(key, self.classes.len() - 1);
                self.classes.len() - 1
            }
        }
    }

    pub fn extend(&mut self, sources: impl IntoIterator<Item = ClassSource>) {
        for s in sources {
            self.insert(s);
        }
    }

    pub fn find(&self, class: &str) -> Option<usize> {
        let class = class.rsplit('.').next().unwrap_or(class);
        self.by_name.get(&class.to_ascii_lowercase()).copied()
    }

    pub fn get(&self, i: usize) -> Option<&ClassEntry> {
        self.classes.get(i)
    }

    /// `class`, its parent, grandparent... (stops at unknown classes and cycles).
    pub fn ancestry(&self, class: usize) -> Vec<usize> {
        let mut chain = vec![class];
        let mut cur = class;
        while let Some(parent) = self.classes[cur].parent().and_then(|p| self.find(p)) {
            if chain.contains(&parent) {
                break;
            }
            chain.push(parent);
            cur = parent;
        }
        chain
    }

    /// Parent names up the chain, including ones not in the index.
    pub fn ancestry_names(&self, class: usize) -> Vec<String> {
        let chain = self.ancestry(class);
        let mut names: Vec<String> = chain
            .iter()
            .map(|&i| self.classes[i].name().to_string())
            .collect();
        if let Some(missing) = self.classes[*chain.last().unwrap()].parent() {
            names.push(missing.to_string());
        }
        names
    }

    /// Direct subclasses, sorted by name.
    pub fn children(&self, class: usize) -> Vec<usize> {
        let name = self.classes[class].name();
        let mut out: Vec<usize> = (0..self.classes.len())
            .filter(|&i| {
                self.classes[i]
                    .parent()
                    .is_some_and(|p| p.eq_ignore_ascii_case(name))
            })
            .collect();
        out.sort_by_key(|&i| self.classes[i].name().to_ascii_lowercase());
        out
    }

    /// Classes whose parent is not in the index (the tree roots).
    pub fn roots(&self) -> Vec<usize> {
        let mut out: Vec<usize> = (0..self.classes.len())
            .filter(|&i| match self.classes[i].parent() {
                None => true,
                Some(p) => self.find(p).is_none_or(|pi| pi == i),
            })
            .collect();
        out.sort_by_key(|&i| self.classes[i].name().to_ascii_lowercase());
        out
    }

    /// Find where `word` is defined, looking from inside class `from`:
    /// a class name, then a member of `from` or its ancestors, then a member
    /// of any indexed class.
    pub fn definition(&self, word: &str, from: Option<usize>) -> Option<Definition> {
        if let Some(c) = self.find(word) {
            return Some(Definition {
                class: c,
                line: self.classes[c].outline.line.max(1),
                member: None,
            });
        }
        if let Some(from) = from {
            for c in self.ancestry(from) {
                if let Some(m) = self.classes[c].outline.member(word) {
                    return Some(Definition {
                        class: c,
                        line: m.line,
                        member: Some(m.clone()),
                    });
                }
            }
        }
        (0..self.classes.len()).find_map(|c| {
            self.classes[c].outline.member(word).map(|m| Definition {
                class: c,
                line: m.line,
                member: Some(m.clone()),
            })
        })
    }

    /// Classes and members whose name starts with `prefix`, for completion.
    pub fn complete(&self, prefix: &str, from: Option<usize>, limit: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |n: &str| {
            if n.len() > prefix.len()
                && n.get(..prefix.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && !out.iter().any(|o| o.eq_ignore_ascii_case(n))
            {
                out.push(n.to_string());
            }
        };
        if let Some(from) = from {
            for c in self.ancestry(from) {
                for m in &self.classes[c].outline.members {
                    add(&m.name);
                }
            }
        }
        for c in &self.classes {
            add(c.name());
        }
        out.truncate(limit);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::Dialect;
    use std::path::PathBuf;

    fn src(class: &str, text: &str) -> ClassSource {
        ClassSource {
            class: class.into(),
            package: "Test".into(),
            dialect: Dialect::Ue2,
            text: text.into(),
            origin: PathBuf::new(),
            from_package: false,
        }
    }

    #[test]
    fn inheritance_and_definitions() {
        let mut idx = ClassIndex::default();
        idx.insert(src(
            "Actor",
            "class Actor extends Object;\nvar float Speed;\nfunction Touch(Actor Other) {}\n",
        ));
        idx.insert(src(
            "Mutator",
            "class Mutator extends Info;\nfunction ModifyPlayer(Pawn P) {}\n",
        ));
        idx.insert(src("Info", "class Info extends Actor;\n"));
        let mine = idx.insert(src(
            "MyMut",
            "class MyMut extends Engine.Mutator;\n\nfunction ModifyPlayer(Pawn P) { Speed = 1; }\n",
        ));

        let names: Vec<_> = idx
            .ancestry(mine)
            .iter()
            .map(|&i| idx.get(i).unwrap().name().to_string())
            .collect();
        assert_eq!(names, ["MyMut", "Mutator", "Info", "Actor"]);
        assert_eq!(idx.ancestry_names(mine).last().unwrap(), "Object");

        let d = idx.definition("Speed", Some(mine)).unwrap();
        assert_eq!(idx.get(d.class).unwrap().name(), "Actor");
        assert_eq!(d.line, 2);
        // Own override wins over the parent's.
        let d = idx.definition("modifyplayer", Some(mine)).unwrap();
        assert_eq!(d.class, mine);
        let d = idx.definition("mutator", None).unwrap();
        assert!(d.member.is_none());

        assert_eq!(idx.roots().len(), 1);
        let info = idx.find("Info").unwrap();
        assert_eq!(idx.children(info).len(), 1);
        assert!(idx
            .complete("Mo", Some(mine), 10)
            .contains(&"ModifyPlayer".to_string()));
    }
}
