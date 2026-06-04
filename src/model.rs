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
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocationRange {
    //当前元素在源码中的起始行号
    pub start_line: usize,
    // 起始列号
    pub start_column: usize,
    // 结束行号。
    pub end_line: usize,
    // 结束列号。
    pub end_column: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ScopeInfo {
    //当前作用域编号。
    pub id: usize,
    // 作用域名称
    pub label: String,
    #[serde(rename = "parent_id")]
    //父级作用域id、
    pub f_id: Option<usize>,
    // 作用域范围。
    pub range: LocationRange,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VariableInfo {
    // 变量编号
    pub id: usize,
    // 变量名
    pub name: String,
    // 变量的类别
    pub kind: VariableKind,
    // 变量是否可变
    pub mutable: bool,
    // 变量声明所在的位置
    pub declared_at: LocationRange,
    #[serde(rename = "scope_id")]
    // 变量所属的作用域编号
    pub s_id: usize,
    #[serde(rename = "owner")]
    //结构体字段所属的结构体名称
    pub syz: Option<String>,
    #[serde(rename = "type_hint")]
    // 推断或显式标注出的变量类型
    pub lx: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OwnershipEvent {
    // 所有权事件的类型
    pub kind: OwnershipEventKind,
    // 所有权事件发生的行号
    pub line: usize,
    // 列号。
    pub column: usize,
    #[serde(rename = "scope_id")]
    // 事件发生时所在的作用域编号
    pub s_id: usize,
    // 所有权来源变量名
    pub from: Option<String>,
    // 所有权改变的目标变量名。
    pub to: String,
    // 触发该事件的源码
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AnalysisReport {
    // 被分析源文件的路径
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
            output.push_str(&format!(
                "  [作用域{id}] {label} 行 {start}-{end}\n",
                id = scope.id,
                label = render_scope_label(&scope.label),
                start = scope.range.start_line,
                end = scope.range.end_line
            ));
        }

        output.push_str("\n变量:\n");
        for variable in &self.variables {
            //输出内容。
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
            line.push('\n');
            output.push_str(&line);
        }

        output.push_str("\n所有权事件:\n");
        if self.events.is_empty() {
            output.push_str("  (未检测到第一阶段所有权事件)\n");
        } else {
            for event in &self.events {
                match (&event.kind, &event.from) {
                    (OwnershipEventKind::Create, _) => output.push_str(&format!(
                        "  第 {line} 行: 创建 => {to}，来源 `{snippet}`\n",
                        line = event.line,
                        to = event.to,
                        snippet = event.snippet
                    )),
                    (OwnershipEventKind::Move, Some(from)) => output.push_str(&format!(
                        "  第 {line} 行: 移动 {from} -> {to}，来源 `{snippet}`\n",
                        line = event.line,
                        from = from,
                        to = event.to,
                        snippet = event.snippet
                    )),
                    (OwnershipEventKind::Move, None) => output.push_str(&format!(
                        "  第 {line} 行: 移动 ? -> {to}，来源 `{snippet}`\n",
                        line = event.line,
                        to = event.to,
                        snippet = event.snippet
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
        //示例的分析报告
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
                        end_line: 4,
                        end_column: 0,
                    },
                },
                ScopeInfo {
                    id: 2,
                    label: "fn main".to_string(),
                    f_id: Some(1),
                    range: LocationRange {
                        start_line: 1,
                        start_column: 0,
                        end_line: 4,
                        end_column: 0,
                    },
                },
            ],
            variables: vec![VariableInfo {
                id: 1,
                name: "x".to_string(),
                kind: VariableKind::Local,
                mutable: false,
                declared_at: LocationRange {
                    start_line: 2,
                    start_column: 8,
                    end_line: 2,
                    end_column: 9,
                },
                s_id: 2,
                syz: None,
                lx: None,
            }],
            events: vec![OwnershipEvent {
                kind: OwnershipEventKind::Create,
                line: 2,
                column: 12,
                s_id: 2,
                from: None,
                to: "x".to_string(),
                snippet: r#"String::from("hello")"#.to_string(),
            }],
        };
        let rendered = report.render_human();

        assert!(rendered.contains("源文件: sample.rs"));
        assert!(rendered.contains("[作用域1] 文件 行 1-4"));
        assert!(rendered.contains("[作用域2] 函数 main 行 1-4"));
        assert!(rendered.contains("[变量1] x 作用域=2 行=2 可变=否 类型=-"));
        assert!(!rendered.contains("所有者="));
        assert!(rendered.contains("第 2 行: 创建 => x"));
    }
}
