use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VariableKind {
    Local,
    Parameter,
    StructField,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipEventKind {
    Create,
    Move,
    BorrowShared,
    BorrowMutable,
    BorrowEnd,
    BorrowConflict,
    MoveIntoCall,
    ReturnMove,
    Drop,
    SmartPointerWrap { wrapper: String },
    CloneRefCounted,
    InteriorBorrow { is_mutable: bool },
    InteriorRead { wrapper: String },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocationRange {
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ScopeInfo {
    pub id: usize,
    pub label: String,
    #[serde(rename = "parent_id")]
    pub f_id: Option<usize>,
    pub range: LocationRange,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetimes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VariableInfo {
    pub id: usize,
    pub name: String,
    pub kind: VariableKind,
    pub mutable: bool,
    pub declared_at: LocationRange,
    #[serde(rename = "scope_id")]
    pub s_id: usize,
    #[serde(rename = "owner")]
    pub syz: Option<String>,
    #[serde(rename = "type_hint")]
    pub lx: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OwnershipEvent {
    pub kind: OwnershipEventKind,
    pub line: usize,
    pub column: usize,
    #[serde(rename = "scope_id")]
    pub s_id: usize,
    pub from: Option<String>,
    pub to: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AnalysisReport {
    pub source_path: String,
    pub scopes: Vec<ScopeInfo>,
    pub variables: Vec<VariableInfo>,
    pub events: Vec<OwnershipEvent>,
}

impl AnalysisReport {
    pub fn render_human(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!("源文件: {}\n", self.source_path));
        output.push_str("\n作用域:\n");
        for scope in &self.scopes {
            let mut line = format!(
                "  [作用域{id}] {label} 行 {start}-{end}",
                id = scope.id,
                label = render_scope_label(&scope.label),
                start = scope.range.start_line,
                end = scope.range.end_line
            );
            if !scope.lifetimes.is_empty() {
                line.push_str(&format!(" 生命周期={}", scope.lifetimes.join(", ")));
            }
            line.push('\n');
            output.push_str(&line);
        }

        output.push_str("\n变量:\n");
        for variable in &self.variables {
            let mut line = format!(
                "  [变量{id}] {name} 作用域={scope} 行={line_no} 可变={mutable} 类型={type_hint}",
                id = variable.id,
                name = variable.name,
                scope = variable.s_id,
                line_no = variable.declared_at.start_line,
                mutable = if variable.mutable { "是" } else { "否" },
                type_hint = variable.lx.as_deref().unwrap_or("-")
            );
            if let Some(owner) = variable.syz.as_deref() {
                line.push_str(&format!(" 所有者={owner}"));
            }
            if let Some(lifetime) = variable.lifetime.as_deref() {
                line.push_str(&format!(" 生命周期={lifetime}"));
            }
            line.push('\n');
            output.push_str(&line);
        }

        output.push_str("\n所有权事件:\n");
        if self.events.is_empty() {
            output.push_str("  (未检测到所有权事件)\n");
        } else {
            for event in &self.events {
                match (&event.kind, &event.from) {
                    (OwnershipEventKind::Create, _) => output.push_str(&format!(
                        "  第 {line} 行: 创建 => {to}\n",
                        line = event.line,
                        to = event.to
                    )),
                    (OwnershipEventKind::Move, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 移动 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::BorrowShared, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 不可变借用 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::BorrowMutable, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 可变借用 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::BorrowEnd, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 借用结束 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::BorrowConflict, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 借用冲突 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::MoveIntoCall, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 调用转移 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::ReturnMove, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 返回转移 {from} -> {to}\n",
                        line = event.line,
                        from = from,
                        to = event.to
                    )),
                    (OwnershipEventKind::Drop, _) => output.push_str(&format!(
                        "  第 {line} 行: Drop => {to}\n",
                        line = event.line,
                        to = event.to
                    )),
                    (OwnershipEventKind::SmartPointerWrap { wrapper }, _) => {
                        output.push_str(&format!(
                            "  第 {line} 行: {wrapper} 包裹 {from} -> {to}\n",
                            line = event.line,
                            from = event.from.as_deref().unwrap_or("_"),
                            to = event.to,
                            wrapper = wrapper,
                        ))
                    }
                    (OwnershipEventKind::CloneRefCounted, _) => output.push_str(&format!(
                        "  第 {line} 行: 引用计数克隆 {from} -> {to}\n",
                        line = event.line,
                        from = event.from.as_deref().unwrap_or("_"),
                        to = event.to,
                    )),
                    (OwnershipEventKind::InteriorBorrow { is_mutable }, _) => {
                        let borrow_kind = if *is_mutable {
                            "可变内部借用"
                        } else {
                            "不可变内部借用"
                        };
                        output.push_str(&format!(
                            "  第 {line} 行: {borrow_kind} {from} -> {to}\n",
                            line = event.line,
                            from = event.from.as_deref().unwrap_or("_"),
                            to = event.to,
                        ));
                    }
                    (OwnershipEventKind::InteriorRead { wrapper }, _) => output.push_str(&format!(
                        "  第 {line} 行: {wrapper} 读取 {from} -> {to}\n",
                        line = event.line,
                        wrapper = wrapper,
                        from = event.from.as_deref().unwrap_or("_"),
                        to = event.to,
                    )),
                    (_, None) => output.push_str(&format!(
                        "  第 {line} 行: {kind:?} => {to}\n",
                        kind = event.kind,
                        line = event.line,
                        to = event.to
                    )),
                }
            }
        }

        output
    }
}

fn render_scope_label(label: &str) -> String {
    if label == "file" {
        "文件".to_string()
    } else if label == "block" {
        "代码块".to_string()
    } else if label == "impl" {
        "impl 实现块".to_string()
    } else if let Some(name) = label.strip_prefix("fn ") {
        format!("函数 {name}")
    } else if let Some(name) = label.strip_prefix("struct ") {
        format!("结构体 {name}")
    } else {
        label.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AnalysisReport, LocationRange, OwnershipEvent, OwnershipEventKind, ScopeInfo, VariableInfo,
        VariableKind,
    };

    #[test]
    fn renders_human_output_in_chinese() {
        let report = AnalysisReport {
            source_path: "sample.rs".to_string(),
            scopes: vec![
                ScopeInfo {
                    id: 1,
                    label: "file".to_string(),
                    f_id: None,
                    range: LocationRange {
                        start_line: 1,
                        start_column: 0,
                        end_line: 6,
                        end_column: 0,
                    },
                    lifetimes: Vec::new(),
                },
                ScopeInfo {
                    id: 2,
                    label: "fn borrow_name".to_string(),
                    f_id: Some(1),
                    range: LocationRange {
                        start_line: 1,
                        start_column: 0,
                        end_line: 6,
                        end_column: 0,
                    },
                    lifetimes: vec!["'a".to_string()],
                },
            ],
            variables: vec![VariableInfo {
                id: 1,
                name: "name".to_string(),
                kind: VariableKind::Parameter,
                mutable: false,
                declared_at: LocationRange {
                    start_line: 1,
                    start_column: 16,
                    end_line: 1,
                    end_column: 20,
                },
                s_id: 2,
                syz: None,
                lx: Some("&'a String".to_string()),
                lifetime: Some("'a".to_string()),
            }],
            events: vec![
                OwnershipEvent {
                    kind: OwnershipEventKind::BorrowShared,
                    line: 2,
                    column: 12,
                    s_id: 2,
                    from: Some("name".to_string()),
                    to: "alias".to_string(),
                    snippet: "&name".to_string(),
                },
                OwnershipEvent {
                    kind: OwnershipEventKind::Drop,
                    line: 5,
                    column: 0,
                    s_id: 2,
                    from: None,
                    to: "user".to_string(),
                    snippet: "scope_end".to_string(),
                },
                OwnershipEvent {
                    kind: OwnershipEventKind::BorrowEnd,
                    line: 5,
                    column: 1,
                    s_id: 2,
                    from: Some("name".to_string()),
                    to: "alias".to_string(),
                    snippet: "scope_end".to_string(),
                },
            ],
        };
        let rendered = report.render_human();

        assert!(rendered.contains("源文件: sample.rs"));
        assert!(rendered.contains("[作用域1] 文件 行 1-6"));
        assert!(rendered.contains("[作用域2] 函数 borrow_name 行 1-6 生命周期='a"));
        assert!(
            rendered.contains("[变量1] name 作用域=2 行=1 可变=否 类型=&'a String 生命周期='a")
        );
        assert!(rendered.contains("第 2 行: 不可变借用 name -> alias"));
        assert!(rendered.contains("第 5 行: Drop => user"));
        assert!(rendered.contains("第 5 行: 借用结束 name -> alias"));
    }

    #[test]
    fn renders_smart_pointer_events_in_chinese() {
        let report = AnalysisReport {
            source_path: "smart.rs".to_string(),
            scopes: Vec::new(),
            variables: Vec::new(),
            events: vec![
                OwnershipEvent {
                    kind: OwnershipEventKind::SmartPointerWrap {
                        wrapper: "Box".to_string(),
                    },
                    line: 3,
                    column: 20,
                    s_id: 1,
                    from: Some("value".to_string()),
                    to: "Box<_>".to_string(),
                    snippet: "value".to_string(),
                },
                OwnershipEvent {
                    kind: OwnershipEventKind::CloneRefCounted,
                    line: 5,
                    column: 16,
                    s_id: 1,
                    from: Some("rc1".to_string()),
                    to: "rc2".to_string(),
                    snippet: "Rc::clone(&rc1)".to_string(),
                },
                OwnershipEvent {
                    kind: OwnershipEventKind::InteriorBorrow { is_mutable: true },
                    line: 7,
                    column: 5,
                    s_id: 1,
                    from: Some("cell".to_string()),
                    to: "ref_mut".to_string(),
                    snippet: "cell.borrow_mut()".to_string(),
                },
                OwnershipEvent {
                    kind: OwnershipEventKind::InteriorRead {
                        wrapper: "Cell".to_string(),
                    },
                    line: 9,
                    column: 5,
                    s_id: 1,
                    from: Some("cell".to_string()),
                    to: "copied".to_string(),
                    snippet: "cell.get()".to_string(),
                },
            ],
        };
        let rendered = report.render_human();
        assert!(rendered.contains("第 3 行: Box 包裹 value -> Box<_>"));
        assert!(rendered.contains("第 5 行: 引用计数克隆 rc1 -> rc2"));
        assert!(rendered.contains("第 7 行: 可变内部借用 cell -> ref_mut"));
        assert!(rendered.contains("第 9 行: Cell 读取 cell -> copied"));
    }
}
