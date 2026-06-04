use crate::error::AppError;
use crate::model::{
    AnalysisReport, LocationRange, OwnershipEvent, OwnershipEventKind, ScopeInfo, VariableInfo,
    VariableKind,
};
use proc_macro2::Span;
use quote::ToTokens;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{
    Block, Expr, Field, File, FnArg, ImplItem, Item, ItemFn, ItemImpl, ItemStruct, Local, Pat,
    PatIdent, Signature,
};

pub struct OwnershipAnalyzer;

impl OwnershipAnalyzer {
    pub fn analyze_file(path: &Path) -> Result<AnalysisReport, AppError> {
        // 读取到的 Rust 源码
        let source = fs::read_to_string(path)?;
        // 表示将源码解析后语法树。
        let file = syn::parse_file(&source)?;
        Ok(Self::analyze_parsed(
            path.to_string_lossy().as_ref(),
            &source,
            &file,
        ))
    }

    pub fn analyze_source(source_path: &str, source: &str) -> Result<AnalysisReport, AppError> {
        // 根据输入源码文本解析出的语法树。
        let file = syn::parse_file(source)?;
        Ok(Self::analyze_parsed(source_path, source, &file))
    }

    fn analyze_parsed(source_path: &str, source: &str, file: &File) -> AnalysisReport {
        //当前源码总行数
        let total_lines = source.lines().count().max(1);
        // 表示整个文件级别的根作用域
        let root_scope = ScopeInfo {
            id: 1,
            label: "file".to_string(),
            f_id: None,
            range: LocationRange {
                start_line: 1,
                start_column: 0,
                end_line: total_lines,
                end_column: 0,
            },
        };
        //表示遍历语法树并收集分析结果的访问器
        let mut collector = Collector::new(root_scope);
        collector.visit_file(file);
        collector.into_report(source_path)
    }
}

#[derive(Debug, Clone)]
struct Binding {
    name: String,
    mutable: bool,
    span: Span,
}

struct Collector {
    scopes: Vec<ScopeInfo>,
    variables: Vec<VariableInfo>,
    events: Vec<OwnershipEvent>,
    scope_stack: Vec<usize>,
    known_bindings: HashMap<String, usize>,
    next_scope_id: usize,
    next_variable_id: usize,
}

impl Collector {
    fn new(root_scope: ScopeInfo) -> Self {
        Self {
            scopes: vec![root_scope],
            variables: Vec::new(),
            events: Vec::new(),
            scope_stack: vec![1],
            known_bindings: HashMap::new(),
            next_scope_id: 2,
            next_variable_id: 1,
        }
    }

    fn into_report(self, source_path: &str) -> AnalysisReport {
        AnalysisReport {
            source_path: source_path.to_string(),
            scopes: self.scopes,
            variables: self.variables,
            events: self.events,
        }
    }

    fn current_scope_id(&self) -> usize {
        *self
            .scope_stack
            .last()
            .expect("root scope is always present")
    }

    fn push_scope(&mut self, label: String, span: Span) {
        // 表示即将入栈中的新作用域对象
        let scope = ScopeInfo {
            id: self.next_scope_id,
            label,
            f_id: Some(self.current_scope_id()),
            range: range_from_span(span),
        };
        self.scope_stack.push(scope.id);
        self.scopes.push(scope);
        self.next_scope_id += 1;
    }

    fn pop_scope(&mut self) {
        let _ = self.scope_stack.pop();
    }

    fn register_variable(
        &mut self,
        binding: Binding,
        kind: VariableKind,
        lx: Option<String>,
        syz: Option<String>,
    ) {
        //表示当前完成的变量
        let variable = VariableInfo {
            id: self.next_variable_id,
            name: binding.name.clone(),
            kind,
            mutable: binding.mutable,
            declared_at: range_from_span(binding.span),
            s_id: self.current_scope_id(),
            syz,
            lx,
        };
        self.known_bindings
            .insert(binding.name.clone(), self.next_variable_id);
        self.variables.push(variable);
        self.next_variable_id += 1;
    }

    fn register_event(&mut self, event: OwnershipEvent) {
        self.events.push(event);
    }

    fn collect_signature_inputs(&mut self, signature: &Signature) {
        for input in &signature.inputs {
            match input {
                FnArg::Receiver(receiver) => {
                    //self 或 &self 这样的接收者参数绑定信息
                    let binding = Binding {
                        name: if receiver.reference.is_some() {
                            "&self".to_string()
                        } else {
                            "self".to_string()
                        },
                        mutable: receiver.mutability.is_some(),
                        span: receiver.span(),
                    };
                    //接收者参数的文本类型
                    let lx = Some(receiver.to_token_stream().to_string());
                    self.register_variable(binding, VariableKind::Parameter, lx, None);
                }
                FnArg::Typed(pat_type) => {
                    for binding in extract_bindings_from_pat(&pat_type.pat) {
                        // 普通函数参数对应的类型提示
                        let lx = Some(pat_type.ty.to_token_stream().to_string());
                        self.register_variable(binding, VariableKind::Parameter, lx, None);
                    }
                }
            }
        }
    }

    fn collect_struct_fields(&mut self, item_struct: &ItemStruct) {
        self.push_scope(format!("struct {}", item_struct.ident), item_struct.span());
        //当前正在处理的结构体
        let syz = item_struct.ident.to_string();
        for (index, field) in item_struct.fields.iter().enumerate() {
            self.register_struct_field(field, index, &syz);
        }
        self.pop_scope();
    }

    fn register_struct_field(&mut self, field: &Field, index: usize, syz: &str) {
        // 结构体字段名
        let name = field
            .ident
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("#{index}"));
        let binding = Binding {
            name,
            mutable: false,
            span: field.span(),
        };
        self.register_variable(
            binding,
            VariableKind::StructField,
            Some(field.ty.to_token_stream().to_string()),
            Some(syz.to_string()),
        );
    }

    fn inspect_local(&mut self, local: &Local) {
        // 当前 let 模式里解析出的所有变量绑定
        let bindings = extract_bindings_from_pat(&local.pat);
        if bindings.len() == 1
            && let Some(init) = &local.init
            && let Some(event) = self.classify_initializer(&bindings[0].name, &init.expr)
        {
            self.register_event(event);
        }

        //  局部变量推断出的类型提示
        let lx = infer_type_hint_from_local(local);
        for binding in bindings {
            self.register_variable(binding, VariableKind::Local, lx.clone(), None);
        }
    }

    fn classify_initializer(&self, target_name: &str, expr: &Expr) -> Option<OwnershipEvent> {
        if matches!(expr, Expr::Reference(_)) {
            return None;
        }

        // 初始化表达式在源码中的位置范围
        let position = range_from_span(expr.span());
        // 当前初始化行为所在的作用域编号
        let s_id = self.current_scope_id();
        //初始化表达式转成的源码
        let snippet = expr.to_token_stream().to_string();

        if let Some(source_name) = resolve_path_ident(expr)
            && self.known_bindings.contains_key(&source_name)
        {
            return Some(OwnershipEvent {
                kind: OwnershipEventKind::Move,
                line: position.start_line,
                column: position.start_column,
                s_id,
                from: Some(source_name),
                to: target_name.to_string(),
                snippet,
            });
        }

        Some(OwnershipEvent {
            kind: OwnershipEventKind::Create,
            line: position.start_line,
            column: position.start_column,
            s_id,
            from: None,
            to: target_name.to_string(),
            snippet,
        })
    }
}

impl<'ast> Visit<'ast> for Collector {
    fn visit_item_fn(&mut self, item_fn: &'ast ItemFn) {
        self.push_scope(format!("fn {}", item_fn.sig.ident), item_fn.block.span());
        self.collect_signature_inputs(&item_fn.sig);
        for stmt in &item_fn.block.stmts {
            self.visit_stmt(stmt);
        }
        self.pop_scope();
    }

    fn visit_item_struct(&mut self, item_struct: &'ast ItemStruct) {
        self.collect_struct_fields(item_struct);
    }

    fn visit_item_impl(&mut self, item_impl: &'ast ItemImpl) {
        self.push_scope("impl".to_string(), item_impl.span());
        for item in &item_impl.items {
            if let ImplItem::Fn(method) = item {
                self.push_scope(format!("fn {}", method.sig.ident), method.block.span());
                self.collect_signature_inputs(&method.sig);
                for stmt in &method.block.stmts {
                    self.visit_stmt(stmt);
                }
                self.pop_scope();
            }
        }
        self.pop_scope();
    }

    fn visit_local(&mut self, local: &'ast Local) {
        self.inspect_local(local);
        syn::visit::visit_local(self, local);
    }

    fn visit_block(&mut self, block: &'ast Block) {
        self.push_scope("block".to_string(), block.span());
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
        }
        self.pop_scope();
    }

    fn visit_item(&mut self, item: &'ast Item) {
        match item {
            Item::Fn(item_fn) => self.visit_item_fn(item_fn),
            Item::Struct(item_struct) => self.visit_item_struct(item_struct),
            Item::Impl(item_impl) => self.visit_item_impl(item_impl),
            _ => syn::visit::visit_item(self, item),
        }
    }
}

fn extract_bindings_from_pat(pat: &Pat) -> Vec<Binding> {
    // 从模式里提取出的所有变量绑定集合
    let mut bindings = Vec::new();
    match pat {
        Pat::Ident(PatIdent {
            ident, mutability, ..
        }) => {
            bindings.push(Binding {
                name: ident.to_string(),
                mutable: mutability.is_some(),
                span: ident.span(),
            });
        }
        Pat::Tuple(tuple) => {
            for elem in &tuple.elems {
                bindings.extend(extract_bindings_from_pat(elem));
            }
        }
        Pat::TupleStruct(tuple_struct) => {
            for elem in &tuple_struct.elems {
                bindings.extend(extract_bindings_from_pat(elem));
            }
        }
        Pat::Struct(struct_pat) => {
            for field in &struct_pat.fields {
                bindings.extend(extract_bindings_from_pat(&field.pat));
            }
        }
        Pat::Slice(slice) => {
            for elem in &slice.elems {
                bindings.extend(extract_bindings_from_pat(elem));
            }
        }
        Pat::Reference(reference) => {
            bindings.extend(extract_bindings_from_pat(&reference.pat));
        }
        Pat::Type(type_pat) => {
            bindings.extend(extract_bindings_from_pat(&type_pat.pat));
        }
        Pat::Paren(paren) => {
            bindings.extend(extract_bindings_from_pat(&paren.pat));
        }
        Pat::Or(or_pat) => {
            if let Some(first) = or_pat.cases.first() {
                bindings.extend(extract_bindings_from_pat(first));
            }
        }
        _ => {}
    }
    bindings
}

fn infer_type_hint_from_local(local: &Local) -> Option<String> {
    match &local.pat {
        Pat::Type(type_pat) => Some(type_pat.ty.to_token_stream().to_string()),
        _ => local
            .init
            .as_ref()
            .and_then(|init| infer_type_hint_from_expr(&init.expr)),
    }
}

fn infer_type_hint_from_expr(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Struct(expr_struct) => Some(expr_struct.path.to_token_stream().to_string()),
        Expr::Reference(reference) => infer_type_hint_from_expr(&reference.expr).map(|ty| {
            if reference.mutability.is_some() {
                format!("&mut {ty}")
            } else {
                format!("&{ty}")
            }
        }),
        Expr::Lit(expr_lit) => match &expr_lit.lit {
            syn::Lit::Str(_) => Some("&str".to_string()),
            syn::Lit::ByteStr(_) => Some("&[u8]".to_string()),
            syn::Lit::Byte(_) => Some("u8".to_string()),
            syn::Lit::Char(_) => Some("char".to_string()),
            syn::Lit::Int(_) => Some("整数".to_string()),
            syn::Lit::Float(_) => Some("浮点数".to_string()),
            syn::Lit::Bool(_) => Some("bool".to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn resolve_path_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(expr_path) if expr_path.qself.is_none() => {
            // 路径中的各级路径片段
            let mut segments = expr_path.path.segments.iter();
            // 单段变量路径中的标识符
            let segment = segments.next()?;
            if segments.next().is_none() {
                Some(segment.ident.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn range_from_span(span: Span) -> LocationRange {
    //语法节点在源码中的起始位置
    let start = span.start();
    //结束位置
    let end = span.end();
    LocationRange {
        start_line: start.line,
        start_column: start.column,
        end_line: end.line,
        end_column: end.column,
    }
}

#[cfg(test)]
mod tests {
    use super::OwnershipAnalyzer;
    use crate::model::{OwnershipEventKind, VariableKind};

    #[test]
    fn detects_create_and_move_events() {
        // 用于测试的示例
        let source = r#"
fn main() {
    let x = String::from("hello");
    let y = x;
}
"#;

        // 示例源码得到的事件与变量
        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert_eq!(report.events.len(), 2);
        assert_eq!(report.events[0].kind, OwnershipEventKind::Create);
        assert_eq!(report.events[0].to, "x");
        assert_eq!(report.variables[0].id, 1);
        assert_eq!(report.events[1].kind, OwnershipEventKind::Move);
        assert_eq!(report.events[1].from.as_deref(), Some("x"));
        assert_eq!(report.events[1].to, "y");
    }

    #[test]
    fn collects_parameters_struct_fields_and_scopes() {
        // 用于测试参数、字段与作用域收集的源码。
        let source = r#"
struct User {
    name: String,
    age: u8,
}

fn greet(user: User, label: &str) {
    {
        let message = String::from("hi");
        let alias = message;
    }
}
"#;

        // 分析多种语法结构后结果
        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report
                .variables
                .iter()
                .any(|variable| variable.kind == VariableKind::StructField
                    && variable.name == "name"
                    && variable.syz.as_deref() == Some("User"))
        );
        assert!(
            report
                .variables
                .iter()
                .any(|variable| variable.kind == VariableKind::Parameter && variable.name == "user")
        );
        assert!(
            report
                .scopes
                .iter()
                .any(|scope| scope.id == 1 && scope.label == "file")
        );
        assert!(report.scopes.iter().any(|scope| scope.label == "fn greet"));
        assert!(report.scopes.iter().any(|scope| scope.label == "block"));
    }

    #[test]
    fn infers_local_type_from_struct_initializer() {
        // 测试局部变量类型推断的示例
        let source = r#"
struct Book {
    title: String,
}

fn main() {
    let book = Book {
        title: String::from("Rust"),
    };
}
"#;

        // 分析结构体初始化表达式的结果
        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        // 从报告里取出的 book 记录
        let book = report
            .variables
            .iter()
            .find(|variable| variable.name == "book")
            .unwrap();

        assert_eq!(book.lx.as_deref(), Some("Book"));
    }
}
