//! `flow.yaml`: a source's map of which command loads which skills, and when. TechGuys'
//! engineering plugin ships one; the Librarian reads it to answer "what loads this skill?".

use serde::Serialize;
use serde_yaml::Value;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize)]
pub struct FlowLoad {
    pub skill: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowNode {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub loads: Vec<FlowLoad>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Flow {
    pub path: PathBuf,
    pub nodes: Vec<FlowNode>,
}

impl Flow {
    /// Commands (or phases) that load `skill`, with the condition.
    pub fn loaded_by(&self, skill: &str) -> Vec<(String, Option<String>)> {
        self.nodes
            .iter()
            .flat_map(|n| {
                n.loads.iter().filter(|l| l.skill == skill).map(|l| {
                    let who = n
                        .command
                        .as_ref()
                        .map(|c| format!("/{c}"))
                        .unwrap_or_else(|| n.id.clone());
                    (who, l.when.clone())
                })
            })
            .collect()
    }

    pub fn loads_of(&self, command: &str) -> Option<&FlowNode> {
        self.nodes.iter().find(|n| n.command.as_deref() == Some(command))
    }
}

/// Find every `flow.yaml` in a source (root, or a plugin folder up to three levels down).
pub fn find_flows(source_dir: &Path) -> Vec<Flow> {
    WalkDir::new(source_dir)
        .max_depth(3)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && e.file_name() == "flow.yaml")
        .filter(|e| !e.path().components().any(|c| c.as_os_str() == ".git"))
        .filter_map(|e| parse_flow(e.path()))
        .collect()
}

pub fn parse_flow(path: &Path) -> Option<Flow> {
    let raw = fs::read_to_string(path).ok()?;
    let doc: Value = serde_yaml::from_str(&raw).ok()?;
    let nodes = doc.get("nodes")?.as_mapping()?;
    let mut out = Vec::new();
    for (id, node) in nodes {
        let id = id.as_str()?.to_string();
        let command = node.get("command").and_then(Value::as_str).map(str::to_string);
        let mut loads = Vec::new();
        if let Some(list) = node.get("loads").and_then(Value::as_sequence) {
            for item in list {
                match item {
                    Value::String(s) => loads.push(FlowLoad { skill: s.clone(), when: None }),
                    Value::Mapping(_) => {
                        if let Some(skill) = item.get("skill").and_then(Value::as_str) {
                            loads.push(FlowLoad {
                                skill: skill.to_string(),
                                when: item.get("when").and_then(Value::as_str).map(str::to_string),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(skill) = node.get("skill").and_then(Value::as_str) {
            loads.push(FlowLoad { skill: skill.to_string(), when: None });
        }
        out.push(FlowNode { id, command, loads });
    }
    Some(Flow { path: path.to_path_buf(), nodes: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loads_and_conditions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.yaml");
        fs::write(
            &path,
            "nodes:\n  build:\n    command: build\n    loads:\n      - incremental-implementation\n      - skill: linear\n        when: the project uses Linear\n  checkpoint:\n    kind: human\n    skill: linear\n",
        )
        .unwrap();
        let flow = parse_flow(&path).unwrap();
        assert_eq!(
            flow.loaded_by("linear"),
            vec![
                ("/build".to_string(), Some("the project uses Linear".to_string())),
                ("checkpoint".to_string(), None)
            ]
        );
        assert_eq!(flow.loads_of("build").unwrap().loads.len(), 2);
    }
}
