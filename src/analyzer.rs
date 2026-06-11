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
    Block, Expr, ExprCall, ExprMethodCall, ExprReturn, Field, File, FnArg, GenericArgument,
    GenericParam, ImplItem, Item, ItemFn, ItemImpl, ItemStruct, Local, Pat, PatIdent,
    PathArguments, Signature, Stmt, Type,
};

pub struct OwnershipAnalyzer;

impl OwnershipAnalyzer {
    pub fn analyze_file(path: &Path) -> Result<AnalysisReport, AppError> {
        let source = fs::read_to_string(path)?;
        let file = syn::parse_file(&source)?;
        Ok(Self::analyze_parsed(
            path.to_string_lossy().as_ref(),
            &source,
            &file,
        ))
    }

    pub fn analyze_source(source_path: &str, source: &str) -> Result<AnalysisReport, AppError> {
        let file = syn::parse_file(source)?;
        Ok(Self::analyze_parsed(source_path, source, &file))
    }

    fn analyze_parsed(source_path: &str, source: &str, file: &File) -> AnalysisReport {
        let total_lines = source.lines().count().max(1);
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
            lifetimes: Vec::new(),
        };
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

#[derive(Debug, Clone)]
struct BindingState {
    name: String,
    kind: VariableKind,
    lx: Option<String>,
    lifetime: Option<String>,
    is_ref: bool,
    moved: bool,
    jy_src: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParameterFlow {
    Owned,
    SharedBorrow,
    MutableBorrow,
}

#[derive(Debug, Clone)]
struct ParameterInfo {
    label: String,
    flow: ParameterFlow,
}

#[derive(Debug, Clone)]
struct CallableSignature {
    params: Vec<ParameterInfo>,
    has_receiver: bool,
    ret_lx: Option<String>,
    ret_lt: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingBorrow {
    src: String,
    is_mut: bool,
}

enum SmartPtrInitializerResult {
    Unhandled,
    Handled(Option<PendingBorrow>),
}

#[derive(Debug, Clone)]
struct ActiveBorrow {
    jyr: String,
    is_mut: bool,
}

struct Collector {
    scopes: Vec<ScopeInfo>,
    variables: Vec<VariableInfo>,
    events: Vec<OwnershipEvent>,
    scope_stack: Vec<usize>,
    vars_by_scope: HashMap<usize, Vec<usize>>,
    states: HashMap<usize, BindingState>,
    vis: HashMap<String, Vec<usize>>,
    act_jy: HashMap<String, Vec<ActiveBorrow>>,
    next_sid: usize,
    next_vid: usize,
    call_sigs: HashMap<String, CallableSignature>,
}

impl Collector {
    fn new(root_scope: ScopeInfo) -> Self {
        Self {
            scopes: vec![root_scope],
            variables: Vec::new(),
            events: Vec::new(),
            scope_stack: vec![1],
            vars_by_scope: HashMap::new(),
            states: HashMap::new(),
            vis: HashMap::new(),
            act_jy: HashMap::new(),
            next_sid: 2,
            next_vid: 1,
            call_sigs: HashMap::new(),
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

    fn push_scope(&mut self, label: String, span: Span, lifetimes: Vec<String>) {
        let scope = ScopeInfo {
            id: self.next_sid,
            label,
            f_id: Some(self.current_scope_id()),
            range: range_from_span(span),
            lifetimes,
        };
        self.scope_stack.push(scope.id);
        self.scopes.push(scope);
        self.next_sid += 1;
    }

    fn pop_scope(&mut self) {
        let Some(scope_id) = self.scope_stack.pop() else {
            return;
        };
        let Some(scope_range) = self.scope_range(scope_id).cloned() else {
            return;
        };
        let variable_ids = self.vars_by_scope.remove(&scope_id).unwrap_or_default();
        for variable_id in variable_ids.iter().rev().copied() {
            let Some(state) = self.states.get(&variable_id).cloned() else {
                continue;
            };
            if let Some(src) = state.jy_src.as_deref() {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::BorrowEnd,
                    line: scope_range.end_line,
                    column: scope_range.end_column,
                    s_id: scope_id,
                    from: Some(src.to_string()),
                    to: state.name.clone(),
                    snippet: "scope_end".to_string(),
                });
                self.remove_active_borrow(src, &state.name);
            }
            if self.should_drop(&state) {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::Drop,
                    line: scope_range.end_line,
                    column: scope_range.end_column,
                    s_id: scope_id,
                    from: None,
                    to: state.name.clone(),
                    snippet: "scope_end".to_string(),
                });
                self.mark_binding_moved_by_id(variable_id);
            }
        }
        for variable_id in variable_ids {
            if let Some(state) = self.states.remove(&variable_id) {
                let should_remove = if let Some(stack) = self.vis.get_mut(&state.name) {
                    let _ = stack.pop();
                    stack.is_empty()
                } else {
                    false
                };
                if should_remove {
                    self.vis.remove(&state.name);
                }
            }
        }
    }

    fn scope_range(&self, scope_id: usize) -> Option<&LocationRange> {
        self.scopes
            .iter()
            .find(|scope| scope.id == scope_id)
            .map(|scope| &scope.range)
    }

    fn register_variable(
        &mut self,
        binding: Binding,
        kind: VariableKind,
        lx: Option<String>,
        syz: Option<String>,
        lifetime: Option<String>,
    ) {
        let variable_id = self.next_vid;
        let scope_id = self.current_scope_id();
        let is_ref = lx.as_deref().map(is_reference_type_hint).unwrap_or(false);

        self.variables.push(VariableInfo {
            id: variable_id,
            name: binding.name.clone(),
            kind: kind.clone(),
            mutable: binding.mutable,
            declared_at: range_from_span(binding.span),
            s_id: scope_id,
            syz,
            lx: lx.clone(),
            lifetime: lifetime.clone(),
        });
        self.states.insert(
            variable_id,
            BindingState {
                name: binding.name.clone(),
                kind,
                lx,
                lifetime,
                is_ref,
                moved: false,
                jy_src: None,
            },
        );
        self.vis.entry(binding.name).or_default().push(variable_id);
        self.vars_by_scope
            .entry(scope_id)
            .or_default()
            .push(variable_id);
        self.next_vid += 1;
    }

    fn register_event(&mut self, event: OwnershipEvent) {
        self.events.push(event);
    }

    fn register_callable_signature(&mut self, signature: &Signature) {
        self.call_sigs.insert(
            signature.ident.to_string(),
            CallableSignature {
                params: build_parameter_info(signature),
                has_receiver: signature
                    .inputs
                    .first()
                    .is_some_and(|input| matches!(input, FnArg::Receiver(_))),
                ret_lx: return_type_hint(signature),
                ret_lt: return_lifetime(signature),
            },
        );
    }

    fn collect_signature_inputs(&mut self, signature: &Signature) {
        for input in &signature.inputs {
            match input {
                FnArg::Receiver(receiver) => {
                    let type_hint = Some(receiver.to_token_stream().to_string());
                    let lifetime = type_hint
                        .as_deref()
                        .and_then(extract_primary_lifetime_from_type_hint);
                    self.register_variable(
                        Binding {
                            name: "self".to_string(),
                            mutable: receiver.mutability.is_some(),
                            span: receiver.span(),
                        },
                        VariableKind::Parameter,
                        type_hint,
                        None,
                        lifetime,
                    );
                }
                FnArg::Typed(pat_type) => {
                    let type_hint = Some(pat_type.ty.to_token_stream().to_string());
                    let lifetime = extract_primary_lifetime_from_type(&pat_type.ty);
                    for binding in extract_bindings_from_pat(&pat_type.pat) {
                        self.register_variable(
                            binding,
                            VariableKind::Parameter,
                            type_hint.clone(),
                            None,
                            lifetime.clone(),
                        );
                    }
                }
            }
        }
    }

    fn collect_struct_fields(&mut self, item_struct: &ItemStruct) {
        self.push_scope(
            format!("struct {}", item_struct.ident),
            item_struct.span(),
            lifetimes_from_generics(&item_struct.generics),
        );
        let owner = item_struct.ident.to_string();
        for (index, field) in item_struct.fields.iter().enumerate() {
            self.register_struct_field(field, index, &owner);
        }
        self.pop_scope();
    }

    fn register_struct_field(&mut self, field: &Field, index: usize, owner: &str) {
        let name = field
            .ident
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("#{index}"));
        self.register_variable(
            Binding {
                name,
                mutable: false,
                span: field.span(),
            },
            VariableKind::StructField,
            Some(field.ty.to_token_stream().to_string()),
            Some(owner.to_string()),
            extract_primary_lifetime_from_type(&field.ty),
        );
    }

    fn inspect_local(&mut self, local: &Local) {
        let bindings = extract_bindings_from_pat(&local.pat);
        let primary_name = bindings.first().map(|binding| binding.name.clone());
        let pending_borrow = if bindings.len() == 1 {
            local
                .init
                .as_ref()
                .and_then(|init| self.inspect_initializer(bindings[0].name.as_str(), &init.expr))
        } else {
            None
        };
        let type_hint = self.infer_type_hint_from_local(local);
        let lifetime = self.infer_lifetime_from_local(local);
        for binding in bindings {
            self.register_variable(
                binding,
                VariableKind::Local,
                type_hint.clone(),
                None,
                lifetime.clone(),
            );
        }
        if let (Some(target_name), Some(pending_borrow)) = (primary_name, pending_borrow) {
            self.activate_borrow(&target_name, &pending_borrow.src, pending_borrow.is_mut);
        }
    }

    fn inspect_initializer(&mut self, target_name: &str, expr: &Expr) -> Option<PendingBorrow> {
        let pos = range_from_span(expr.span());
        let scope_id = self.current_scope_id();
        let snippet = expr.to_token_stream().to_string();

        if let Expr::Reference(reference) = expr
            && let Some(src) = resolve_path_ident(&reference.expr)
            && self.lookup_binding_state(&src).is_some()
        {
            let kind = if reference.mutability.is_some() {
                OwnershipEventKind::BorrowMutable
            } else {
                OwnershipEventKind::BorrowShared
            };
            self.register_event(OwnershipEvent {
                kind: kind.clone(),
                line: pos.start_line,
                column: pos.start_column,
                s_id: scope_id,
                from: Some(src.clone()),
                to: target_name.to_string(),
                snippet: snippet.clone(),
            });
            if self.borrow_conflicts(&src, kind == OwnershipEventKind::BorrowMutable) {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::BorrowConflict,
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: scope_id,
                    from: Some(src.clone()),
                    to: target_name.to_string(),
                    snippet,
                });
            }
            return Some(PendingBorrow {
                src,
                is_mut: kind == OwnershipEventKind::BorrowMutable,
            });
        }

        if let Expr::MethodCall(expr_method_call) = expr {
            match self.inspect_smart_ptr_method_initializer(target_name, expr_method_call) {
                SmartPtrInitializerResult::Unhandled => {}
                SmartPtrInitializerResult::Handled(pending_borrow) => return pending_borrow,
            }
        }

        if let Some(src) = resolve_path_ident(expr)
            && let Some(src_state) = self.lookup_binding_state(&src).cloned()
        {
            if src_state.is_ref {
                return None;
            }
            self.register_event(OwnershipEvent {
                kind: OwnershipEventKind::Move,
                line: pos.start_line,
                column: pos.start_column,
                s_id: scope_id,
                from: Some(src.clone()),
                to: target_name.to_string(),
                snippet,
            });
            self.mark_binding_moved(&src);
            return None;
        }
        if let Expr::Call(expr_call) = expr
            && let Some(full_path) = resolve_full_callable_path(&expr_call.func)
        {
            if let Some(wrapper) = is_smart_ptr_constructor(&full_path) {
                for arg in &expr_call.args {
                    if let Some(src) = resolve_path_ident(arg)
                        && let Some(state) = self.lookup_binding_state(&src).cloned()
                        && !state.is_ref
                    {
                        let arg_pos = range_from_span(arg.span());
                        self.register_event(OwnershipEvent {
                            kind: OwnershipEventKind::SmartPointerWrap {
                                wrapper: wrapper.to_string(),
                            },
                            line: arg_pos.start_line,
                            column: arg_pos.start_column,
                            s_id: scope_id,
                            from: Some(src.clone()),
                            to: format!("{wrapper}<_>"),
                            snippet: arg.to_token_stream().to_string(),
                        });
                        self.mark_binding_moved(&src);
                    }
                }
            } else if is_refcount_clone(&full_path) {
                for arg in &expr_call.args {
                    let src = if let Expr::Reference(reference) = arg {
                        resolve_path_ident(&reference.expr)
                    } else {
                        resolve_path_ident(arg)
                    };
                    if let Some(src) = src
                        && self.lookup_binding_state(&src).is_some()
                    {
                        self.register_event(OwnershipEvent {
                            kind: OwnershipEventKind::CloneRefCounted,
                            line: pos.start_line,
                            column: pos.start_column,
                            s_id: scope_id,
                            from: Some(src),
                            to: target_name.to_string(),
                            snippet: snippet.clone(),
                        });
                    }
                }
            } else {
                for arg in &expr_call.args {
                    if let Some(src) = resolve_path_ident(arg)
                        && let Some(state) = self.lookup_binding_state(&src).cloned()
                        && !state.is_ref
                    {
                        let arg_pos = range_from_span(arg.span());
                        self.register_event(OwnershipEvent {
                            kind: OwnershipEventKind::MoveIntoCall,
                            line: arg_pos.start_line,
                            column: arg_pos.start_column,
                            s_id: scope_id,
                            from: Some(src.clone()),
                            to: "call_arg".to_string(),
                            snippet: arg.to_token_stream().to_string(),
                        });
                        self.mark_binding_moved(&src);
                    }
                }
            }
        }

        self.register_event(OwnershipEvent {
            kind: OwnershipEventKind::Create,
            line: pos.start_line,
            column: pos.start_column,
            s_id: scope_id,
            from: None,
            to: target_name.to_string(),
            snippet,
        });
        None
    }

    fn inspect_tail_return_in_block(&mut self, block: &Block) {
        if let Some(Stmt::Expr(expr, None)) = block.stmts.last() {
            self.inspect_return_expr(expr);
        }
    }

    fn inspect_return_expr(&mut self, expr: &Expr) {
        let Some(src) = resolve_path_ident(expr) else {
            return;
        };
        let Some(state) = self.lookup_binding_state(&src).cloned() else {
            return;
        };
        if state.is_ref {
            return;
        }
        let pos = range_from_span(expr.span());
        self.register_event(OwnershipEvent {
            kind: OwnershipEventKind::ReturnMove,
            line: pos.start_line,
            column: pos.start_column,
            s_id: self.current_scope_id(),
            from: Some(src.clone()),
            to: "return".to_string(),
            snippet: expr.to_token_stream().to_string(),
        });
        self.mark_binding_moved(&src);
    }

    fn inspect_function_call(&mut self, expr_call: &ExprCall) {
        if let Some(full_path) = resolve_full_callable_path(&expr_call.func) {
            if let Some(wrapper) = is_smart_ptr_constructor(&full_path) {
                self.inspect_smart_ptr_constructor(wrapper, expr_call);
                return;
            }
            if is_refcount_clone(&full_path) {
                self.inspect_refcount_clone(expr_call);
                return;
            }
        }

        let Some(fun) = resolve_callable_name(&expr_call.func) else {
            return;
        };
        if fun == "drop" {
            self.inspect_explicit_drop(expr_call.args.first());
            return;
        }
        let Some(signature) = self.call_sigs.get(&fun).cloned() else {
            return;
        };
        for (arg, param) in expr_call.args.iter().zip(signature.params.iter()) {
            self.inspect_call_argument(&fun, param, arg, false, expr_call.span());
        }
    }

    fn inspect_method_call(&mut self, expr_method_call: &ExprMethodCall) {
        if self.inspect_smart_ptr_method_call(expr_method_call) {
            return;
        }
        let fun = expr_method_call.method.to_string();
        let Some(signature) = self.call_sigs.get(&fun).cloned() else {
            return;
        };
        let mut params = signature.params.iter();
        if signature.has_receiver
            && let Some(self_param) = params.next()
        {
            self.inspect_call_argument(
                &fun,
                self_param,
                &expr_method_call.receiver,
                true,
                expr_method_call.span(),
            );
        }
        for (arg, param) in expr_method_call.args.iter().zip(params) {
            self.inspect_call_argument(&fun, param, arg, false, expr_method_call.span());
        }
    }
    fn inspect_call_argument(
        &mut self,
        callable_name: &str,
        param: &ParameterInfo,
        arg: &Expr,
        allow_implicit_borrow: bool,
        call_span: Span,
    ) {
        let target = format!("{callable_name}::{}", param.label);
        match param.flow {
            ParameterFlow::Owned => {
                let Some(src) = resolve_path_ident(arg) else {
                    return;
                };
                let Some(state) = self.lookup_binding_state(&src).cloned() else {
                    return;
                };
                if state.is_ref {
                    return;
                }
                let pos = range_from_span(arg.span());
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::MoveIntoCall,
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: self.current_scope_id(),
                    from: Some(src.clone()),
                    to: target,
                    snippet: arg.to_token_stream().to_string(),
                });
                self.mark_binding_moved(&src);
            }
            ParameterFlow::SharedBorrow | ParameterFlow::MutableBorrow => {
                let src = if allow_implicit_borrow {
                    resolve_path_ident(arg)
                } else if let Expr::Reference(reference) = arg {
                    resolve_path_ident(&reference.expr)
                } else {
                    None
                };
                let Some(src) = src else {
                    return;
                };
                if self.lookup_binding_state(&src).is_none() {
                    return;
                }
                let is_mut = param.flow == ParameterFlow::MutableBorrow;
                let kind = if is_mut {
                    OwnershipEventKind::BorrowMutable
                } else {
                    OwnershipEventKind::BorrowShared
                };
                let pos = range_from_span(arg.span());
                self.register_event(OwnershipEvent {
                    kind: kind.clone(),
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: self.current_scope_id(),
                    from: Some(src.clone()),
                    to: target.clone(),
                    snippet: arg.to_token_stream().to_string(),
                });
                if self.borrow_conflicts(&src, is_mut) {
                    self.register_event(OwnershipEvent {
                        kind: OwnershipEventKind::BorrowConflict,
                        line: pos.start_line,
                        column: pos.start_column,
                        s_id: self.current_scope_id(),
                        from: Some(src.clone()),
                        to: target.clone(),
                        snippet: arg.to_token_stream().to_string(),
                    });
                }
                let call_range = range_from_span(call_span);
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::BorrowEnd,
                    line: call_range.end_line,
                    column: call_range.end_column,
                    s_id: self.current_scope_id(),
                    from: Some(src),
                    to: target,
                    snippet: "call_end".to_string(),
                });
            }
        }
    }

    fn inspect_explicit_drop(&mut self, arg: Option<&Expr>) {
        let Some(arg) = arg else {
            return;
        };
        let Some(src) = resolve_path_ident(arg) else {
            return;
        };
        let Some(state) = self.lookup_binding_state(&src).cloned() else {
            return;
        };
        if state.is_ref {
            return;
        }
        let pos = range_from_span(arg.span());
        self.register_event(OwnershipEvent {
            kind: OwnershipEventKind::Drop,
            line: pos.start_line,
            column: pos.start_column,
            s_id: self.current_scope_id(),
            from: None,
            to: src.clone(),
            snippet: "drop(...)".to_string(),
        });
        self.mark_binding_moved(&src);
    }
    fn inspect_smart_ptr_constructor(&mut self, wrapper: &str, expr_call: &ExprCall) {
        let scope_id = self.current_scope_id();
        for arg in &expr_call.args {
            let Some(src) = resolve_path_ident(arg) else {
                continue;
            };
            let Some(state) = self.lookup_binding_state(&src).cloned() else {
                continue;
            };
            if state.is_ref {
                continue;
            }
            let arg_pos = range_from_span(arg.span());
            self.register_event(OwnershipEvent {
                kind: OwnershipEventKind::SmartPointerWrap {
                    wrapper: wrapper.to_string(),
                },
                line: arg_pos.start_line,
                column: arg_pos.start_column,
                s_id: scope_id,
                from: Some(src.clone()),
                to: format!("{wrapper}<_>"),
                snippet: arg.to_token_stream().to_string(),
            });
            self.mark_binding_moved(&src);
        }
    }
    fn inspect_refcount_clone(&mut self, expr_call: &ExprCall) {
        let pos = range_from_span(expr_call.span());
        let scope_id = self.current_scope_id();
        for arg in &expr_call.args {
            let src = if let Expr::Reference(reference) = arg {
                resolve_path_ident(&reference.expr)
            } else {
                resolve_path_ident(arg)
            };
            let Some(src) = src else {
                continue;
            };
            if self.lookup_binding_state(&src).is_none() {
                continue;
            }
            self.register_event(OwnershipEvent {
                kind: OwnershipEventKind::CloneRefCounted,
                line: pos.start_line,
                column: pos.start_column,
                s_id: scope_id,
                from: Some(src),
                to: "clone_target".to_string(),
                snippet: expr_call.to_token_stream().to_string(),
            });
        }
    }

    fn inspect_smart_ptr_method_initializer(
        &mut self,
        target_name: &str,
        expr_method_call: &ExprMethodCall,
    ) -> SmartPtrInitializerResult {
        let Some(recv) = resolve_path_ident(&expr_method_call.receiver) else {
            return SmartPtrInitializerResult::Unhandled;
        };
        let Some(wrapper) = self.binding_smart_ptr_family(&recv) else {
            return SmartPtrInitializerResult::Unhandled;
        };
        let method_name = expr_method_call.method.to_string();
        let pos = range_from_span(expr_method_call.span());
        let scope_id = self.current_scope_id();
        let snippet = expr_method_call.to_token_stream().to_string();

        match (wrapper, method_name.as_str()) {
            ("Rc", "clone") | ("Arc", "clone") => {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::CloneRefCounted,
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: scope_id,
                    from: Some(recv),
                    to: target_name.to_string(),
                    snippet,
                });
                SmartPtrInitializerResult::Handled(None)
            }
            ("RefCell", "borrow") | ("RefCell", "borrow_mut") => {
                let is_mut = method_name == "borrow_mut";
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::InteriorBorrow { is_mutable: is_mut },
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: scope_id,
                    from: Some(recv.clone()),
                    to: target_name.to_string(),
                    snippet,
                });
                if self.borrow_conflicts(&recv, is_mut) {
                    self.register_event(OwnershipEvent {
                        kind: OwnershipEventKind::BorrowConflict,
                        line: pos.start_line,
                        column: pos.start_column,
                        s_id: scope_id,
                        from: Some(recv.clone()),
                        to: target_name.to_string(),
                        snippet: expr_method_call.to_token_stream().to_string(),
                    });
                }
                SmartPtrInitializerResult::Handled(Some(PendingBorrow { src: recv, is_mut }))
            }
            ("Cell", "get") | ("Cell", "take") | ("Cell", "replace") => {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::InteriorRead {
                        wrapper: wrapper.to_string(),
                    },
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: scope_id,
                    from: Some(recv.clone()),
                    to: target_name.to_string(),
                    snippet,
                });
                if method_name == "replace" {
                    self.register_cell_method_arg_move(&recv, &method_name, expr_method_call);
                }
                SmartPtrInitializerResult::Handled(None)
            }
            _ => SmartPtrInitializerResult::Unhandled,
        }
    }

    fn inspect_smart_ptr_method_call(&mut self, expr_method_call: &ExprMethodCall) -> bool {
        let Some(recv) = resolve_path_ident(&expr_method_call.receiver) else {
            return false;
        };
        let Some(wrapper) = self.binding_smart_ptr_family(&recv) else {
            return false;
        };
        let method_name = expr_method_call.method.to_string();
        let pos = range_from_span(expr_method_call.span());
        let scope_id = self.current_scope_id();

        match (wrapper, method_name.as_str()) {
            ("Rc", "clone") | ("Arc", "clone") => {
                self.register_event(OwnershipEvent {
                    kind: OwnershipEventKind::CloneRefCounted,
                    line: pos.start_line,
                    column: pos.start_column,
                    s_id: scope_id,
                    from: Some(recv),
                    to: "clone_target".to_string(),
                    snippet: expr_method_call.to_token_stream().to_string(),
                });
                true
            }
            ("Cell", "set") | ("Cell", "replace") => {
                self.register_cell_method_arg_move(&recv, &method_name, expr_method_call);
                true
            }
            _ => false,
        }
    }

    fn register_cell_method_arg_move(
        &mut self,
        receiver_name: &str,
        method_name: &str,
        expr_method_call: &ExprMethodCall,
    ) {
        let Some(arg) = expr_method_call.args.first() else {
            return;
        };
        let Some(src) = resolve_path_ident(arg) else {
            return;
        };
        let Some(state) = self.lookup_binding_state(&src).cloned() else {
            return;
        };
        if state.is_ref {
            return;
        }
        let pos = range_from_span(arg.span());
        self.register_event(OwnershipEvent {
            kind: OwnershipEventKind::MoveIntoCall,
            line: pos.start_line,
            column: pos.start_column,
            s_id: self.current_scope_id(),
            from: Some(src.clone()),
            to: format!("{receiver_name}.{method_name}::value"),
            snippet: arg.to_token_stream().to_string(),
        });
        self.mark_binding_moved(&src);
    }

    fn infer_type_hint_from_local(&self, local: &Local) -> Option<String> {
        match &local.pat {
            Pat::Type(type_pat) => Some(type_pat.ty.to_token_stream().to_string()),
            _ => local
                .init
                .as_ref()
                .and_then(|init| self.infer_type_hint_from_expr(&init.expr)),
        }
    }

    fn infer_type_hint_from_expr(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Path(_) => resolve_path_ident(expr).and_then(|name| {
                self.lookup_binding_state(&name)
                    .and_then(|state| state.lx.clone())
            }),
            Expr::Call(expr_call) => {
                if let Some(full_path) = resolve_full_callable_path(&expr_call.func) {
                    if let Some(wrapper) = is_smart_ptr_constructor(&full_path) {
                        return Some(format!("{wrapper}<_>"));
                    }
                    if is_refcount_clone(&full_path) {
                        let src = expr_call.args.first().and_then(|arg| {
                            if let Expr::Reference(reference) = arg {
                                resolve_path_ident(&reference.expr)
                            } else {
                                resolve_path_ident(arg)
                            }
                        });
                        if let Some(src) = src {
                            return self
                                .lookup_binding_state(&src)
                                .and_then(|state| state.lx.clone());
                        }
                    }
                }
                resolve_callable_name(&expr_call.func).and_then(|name| {
                    self.call_sigs
                        .get(&name)
                        .and_then(|signature| signature.ret_lx.clone())
                })
            }
            Expr::MethodCall(expr_method_call) => {
                let method_name = expr_method_call.method.to_string();
                if method_name == "clone"
                    && let Some(recv) = resolve_path_ident(&expr_method_call.receiver)
                    && matches!(self.binding_smart_ptr_family(&recv), Some("Rc" | "Arc"))
                {
                    return self
                        .lookup_binding_state(&recv)
                        .and_then(|state| state.lx.clone());
                }
                None
            }
            Expr::Reference(reference) => {
                self.infer_type_hint_from_expr(&reference.expr)
                    .map(|inner| {
                        if reference.mutability.is_some() {
                            format!("&mut {inner}")
                        } else {
                            format!("&{inner}")
                        }
                    })
            }
            _ => infer_direct_type_hint_from_expr(expr),
        }
    }

    fn infer_lifetime_from_local(&self, local: &Local) -> Option<String> {
        match &local.pat {
            Pat::Type(type_pat) => extract_primary_lifetime_from_type(&type_pat.ty),
            _ => local
                .init
                .as_ref()
                .and_then(|init| self.infer_lifetime_from_expr(&init.expr)),
        }
    }

    fn infer_lifetime_from_expr(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Path(_) => resolve_path_ident(expr).and_then(|name| {
                self.lookup_binding_state(&name)
                    .and_then(|state| state.lifetime.clone())
            }),
            Expr::Call(expr_call) => resolve_callable_name(&expr_call.func).and_then(|name| {
                self.call_sigs
                    .get(&name)
                    .and_then(|signature| signature.ret_lt.clone())
            }),
            Expr::Reference(reference) => resolve_path_ident(&reference.expr).and_then(|name| {
                self.lookup_binding_state(&name)
                    .and_then(|state| state.lifetime.clone())
            }),
            _ => None,
        }
    }

    fn lookup_binding_state(&self, name: &str) -> Option<&BindingState> {
        self.vis
            .get(name)
            .and_then(|stack| stack.last())
            .and_then(|variable_id| self.states.get(variable_id))
    }

    fn binding_smart_ptr_family(&self, name: &str) -> Option<&'static str> {
        self.lookup_binding_state(name)
            .and_then(|state| state.lx.as_deref())
            .and_then(smart_ptr_family_from_type_hint)
    }

    fn activate_borrow(&mut self, jyr: &str, src: &str, is_mut: bool) {
        let Some(variable_id) = self.vis.get(jyr).and_then(|stack| stack.last()).copied() else {
            return;
        };
        let src_meta = self.lookup_binding_state(src).cloned();
        if let Some(state) = self.states.get_mut(&variable_id) {
            state.jy_src = Some(src.to_string());
            state.is_ref = true;
            if state.lx.is_none() {
                state.lx = Some(
                    match src_meta.as_ref().and_then(|source| source.lx.as_deref()) {
                        Some(source_type) if is_mut => format!("&mut {source_type}"),
                        Some(source_type) => format!("&{source_type}"),
                        None if is_mut => "&mut 借用".to_string(),
                        None => "&借用".to_string(),
                    },
                );
            }
            if state.lifetime.is_none() {
                state.lifetime = src_meta.as_ref().and_then(|source| source.lifetime.clone());
            }
        }
        if let Some(variable) = self
            .variables
            .iter_mut()
            .find(|variable| variable.id == variable_id)
        {
            if variable.lx.is_none() {
                variable.lx = self
                    .states
                    .get(&variable_id)
                    .and_then(|state| state.lx.clone());
            }
            if variable.lifetime.is_none() {
                variable.lifetime = self
                    .states
                    .get(&variable_id)
                    .and_then(|state| state.lifetime.clone());
            }
        }
        self.act_jy
            .entry(src.to_string())
            .or_default()
            .push(ActiveBorrow {
                jyr: jyr.to_string(),
                is_mut,
            });
    }

    fn remove_active_borrow(&mut self, source_name: &str, borrower_name: &str) {
        if let Some(active) = self.act_jy.get_mut(source_name) {
            active.retain(|borrow| borrow.jyr != borrower_name);
            if active.is_empty() {
                self.act_jy.remove(source_name);
            }
        }
    }

    fn borrow_conflicts(&self, source_name: &str, is_mutable: bool) -> bool {
        let Some(active) = self.act_jy.get(source_name) else {
            return false;
        };
        if is_mutable {
            !active.is_empty()
        } else {
            active.iter().any(|borrow| borrow.is_mut)
        }
    }

    fn should_drop(&self, state: &BindingState) -> bool {
        matches!(state.kind, VariableKind::Local | VariableKind::Parameter)
            && !state.is_ref
            && !state.moved
    }

    fn mark_binding_moved(&mut self, name: &str) {
        let Some(variable_id) = self.vis.get(name).and_then(|stack| stack.last()).copied() else {
            return;
        };
        self.mark_binding_moved_by_id(variable_id);
    }

    fn mark_binding_moved_by_id(&mut self, variable_id: usize) {
        if let Some(state) = self.states.get_mut(&variable_id) {
            state.moved = true;
        }
    }
}

impl<'ast> Visit<'ast> for Collector {
    fn visit_item_fn(&mut self, item_fn: &'ast ItemFn) {
        self.register_callable_signature(&item_fn.sig);
        self.push_scope(
            format!("fn {}", item_fn.sig.ident),
            item_fn.block.span(),
            lifetimes_from_generics(&item_fn.sig.generics),
        );
        self.collect_signature_inputs(&item_fn.sig);
        for stmt in &item_fn.block.stmts {
            self.visit_stmt(stmt);
        }
        self.inspect_tail_return_in_block(&item_fn.block);
        self.pop_scope();
    }

    fn visit_item_struct(&mut self, item_struct: &'ast ItemStruct) {
        self.collect_struct_fields(item_struct);
    }

    fn visit_item_impl(&mut self, item_impl: &'ast ItemImpl) {
        self.push_scope(
            "impl".to_string(),
            item_impl.span(),
            lifetimes_from_generics(&item_impl.generics),
        );
        for item in &item_impl.items {
            if let ImplItem::Fn(method) = item {
                self.register_callable_signature(&method.sig);
                self.push_scope(
                    format!("fn {}", method.sig.ident),
                    method.block.span(),
                    lifetimes_from_generics(&method.sig.generics),
                );
                self.collect_signature_inputs(&method.sig);
                for stmt in &method.block.stmts {
                    self.visit_stmt(stmt);
                }
                self.inspect_tail_return_in_block(&method.block);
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
        self.push_scope("block".to_string(), block.span(), Vec::new());
        for stmt in &block.stmts {
            self.visit_stmt(stmt);
        }
        self.pop_scope();
    }

    fn visit_expr_call(&mut self, expr_call: &'ast ExprCall) {
        self.inspect_function_call(expr_call);
        syn::visit::visit_expr_call(self, expr_call);
    }

    fn visit_expr_method_call(&mut self, expr_method_call: &'ast ExprMethodCall) {
        self.inspect_method_call(expr_method_call);
        syn::visit::visit_expr_method_call(self, expr_method_call);
    }

    fn visit_expr_return(&mut self, expr_return: &'ast ExprReturn) {
        if let Some(expr) = &expr_return.expr {
            self.inspect_return_expr(expr);
        }
        syn::visit::visit_expr_return(self, expr_return);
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

fn build_parameter_info(signature: &Signature) -> Vec<ParameterInfo> {
    let mut params = Vec::new();
    let mut index = 1;
    for input in &signature.inputs {
        match input {
            FnArg::Receiver(receiver) => params.push(ParameterInfo {
                label: "self".to_string(),
                flow: if receiver.reference.is_some() {
                    if receiver.mutability.is_some() {
                        ParameterFlow::MutableBorrow
                    } else {
                        ParameterFlow::SharedBorrow
                    }
                } else {
                    ParameterFlow::Owned
                },
            }),
            FnArg::Typed(pat_type) => {
                let label = extract_bindings_from_pat(&pat_type.pat)
                    .first()
                    .map(|binding| binding.name.clone())
                    .unwrap_or_else(|| format!("arg{index}"));
                params.push(ParameterInfo {
                    label,
                    flow: flow_from_type(&pat_type.ty),
                });
                index += 1;
            }
        }
    }
    params
}

fn return_type_hint(signature: &Signature) -> Option<String> {
    match &signature.output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, ty) => Some(ty.to_token_stream().to_string()),
    }
}

fn return_lifetime(signature: &Signature) -> Option<String> {
    match &signature.output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, ty) => extract_primary_lifetime_from_type(ty),
    }
}

fn flow_from_type(ty: &Type) -> ParameterFlow {
    match ty {
        Type::Reference(reference) => {
            if reference.mutability.is_some() {
                ParameterFlow::MutableBorrow
            } else {
                ParameterFlow::SharedBorrow
            }
        }
        _ => ParameterFlow::Owned,
    }
}

fn extract_bindings_from_pat(pat: &Pat) -> Vec<Binding> {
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

fn infer_direct_type_hint_from_expr(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Struct(expr_struct) => Some(expr_struct.path.to_token_stream().to_string()),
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

fn resolve_callable_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(expr_path) if expr_path.qself.is_none() => expr_path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        Expr::Paren(paren) => resolve_callable_name(&paren.expr),
        _ => None,
    }
}

fn resolve_full_callable_path(expr: &Expr) -> Option<Vec<String>> {
    match expr {
        Expr::Path(expr_path) if expr_path.qself.is_none() => Some(
            expr_path
                .path
                .segments
                .iter()
                .map(|seg| seg.ident.to_string())
                .collect(),
        ),
        Expr::Paren(paren) => resolve_full_callable_path(&paren.expr),
        _ => None,
    }
}

fn is_smart_ptr_constructor(path: &[String]) -> Option<&str> {
    if path.len() == 2 && path[1] == "new" {
        match path[0].as_str() {
            "Box" | "Rc" | "Arc" | "RefCell" | "Cell" => Some(path[0].as_str()),
            _ => None,
        }
    } else {
        None
    }
}

fn is_refcount_clone(path: &[String]) -> bool {
    path.len() == 2 && path[1] == "clone" && matches!(path[0].as_str(), "Rc" | "Arc")
}

fn smart_ptr_family_from_type_hint(type_hint: &str) -> Option<&'static str> {
    let normalized = type_hint.replace(' ', "");
    match () {
        _ if normalized.starts_with("Box<")
            || normalized.starts_with("&Box<")
            || normalized.starts_with("&mutBox<") =>
        {
            Some("Box")
        }
        _ if normalized.starts_with("Rc<")
            || normalized.starts_with("&Rc<")
            || normalized.starts_with("&mutRc<") =>
        {
            Some("Rc")
        }
        _ if normalized.starts_with("Arc<")
            || normalized.starts_with("&Arc<")
            || normalized.starts_with("&mutArc<") =>
        {
            Some("Arc")
        }
        _ if normalized.starts_with("RefCell<")
            || normalized.starts_with("&RefCell<")
            || normalized.starts_with("&mutRefCell<") =>
        {
            Some("RefCell")
        }
        _ if normalized.starts_with("Cell<")
            || normalized.starts_with("&Cell<")
            || normalized.starts_with("&mutCell<") =>
        {
            Some("Cell")
        }
        _ => None,
    }
}

fn resolve_path_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(expr_path) if expr_path.qself.is_none() => {
            let mut segments = expr_path.path.segments.iter();
            let segment = segments.next()?;
            if segments.next().is_none() {
                Some(segment.ident.to_string())
            } else {
                None
            }
        }
        Expr::Paren(paren) => resolve_path_ident(&paren.expr),
        _ => None,
    }
}

fn lifetimes_from_generics(generics: &syn::Generics) -> Vec<String> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            GenericParam::Lifetime(lifetime) => {
                Some(lifetime.lifetime.to_token_stream().to_string())
            }
            _ => None,
        })
        .collect()
}

fn extract_primary_lifetime_from_type(ty: &Type) -> Option<String> {
    match ty {
        Type::Reference(reference) => reference
            .lifetime
            .as_ref()
            .map(|lifetime| lifetime.to_token_stream().to_string())
            .or_else(|| extract_primary_lifetime_from_type(&reference.elem)),
        Type::Path(type_path) => {
            for segment in &type_path.path.segments {
                if let PathArguments::AngleBracketed(arguments) = &segment.arguments {
                    for argument in &arguments.args {
                        match argument {
                            GenericArgument::Lifetime(lifetime) => {
                                return Some(lifetime.to_token_stream().to_string());
                            }
                            GenericArgument::Type(inner_type) => {
                                if let Some(lifetime) =
                                    extract_primary_lifetime_from_type(inner_type)
                                {
                                    return Some(lifetime);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            None
        }
        Type::Paren(paren) => extract_primary_lifetime_from_type(&paren.elem),
        _ => None,
    }
}

fn extract_primary_lifetime_from_type_hint(type_hint: &str) -> Option<String> {
    type_hint
        .split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '>' || ch == '<')
        .find(|part| part.starts_with('\''))
        .map(ToString::to_string)
}

fn is_reference_type_hint(type_hint: &str) -> bool {
    type_hint.trim_start().starts_with('&')
}

fn range_from_span(span: Span) -> LocationRange {
    let start = span.start();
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
    fn detects_create_move_and_drop_events() {
        let source = r#"
fn main() {
    let x = String::from("hello");
    let y = x;
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report
                .events
                .iter()
                .any(|event| event.kind == OwnershipEventKind::Create && event.to == "x")
        );
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::Move
                && event.from.as_deref() == Some("x")
                && event.to == "y"
        }));
        assert!(
            report
                .events
                .iter()
                .any(|event| event.kind == OwnershipEventKind::Drop && event.to == "y")
        );
    }

    #[test]
    fn collects_parameters_struct_fields_and_scopes() {
        let source = r#"
struct User<'a> {
    name: &'a str,
    age: u8,
}

fn greet<'a>(user: User<'a>, label: &'a str) {
    {
        let message = String::from("hi");
        let alias = &message;
    }
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(report.variables.iter().any(|variable| {
            variable.kind == VariableKind::StructField
                && variable.name == "name"
                && variable.syz.as_deref() == Some("User")
                && variable.lifetime.as_deref() == Some("'a")
        }));
        assert!(report
            .variables
            .iter()
            .any(|variable| variable.kind == VariableKind::Parameter && variable.name == "user"));
        assert!(
            report
                .scopes
                .iter()
                .any(|scope| scope.id == 1 && scope.label == "file")
        );
        assert!(report.scopes.iter().any(|scope| scope.label == "fn greet"));
        assert!(report
            .scopes
            .iter()
            .any(|scope| scope.label == "fn greet" && scope.lifetimes == vec!["'a".to_string()]));
        assert!(report.scopes.iter().any(|scope| scope.label == "block"));
    }

    #[test]
    fn detects_second_phase_events_and_lifetimes() {
        let source = r#"
fn take_ref(value: &String) {}

fn passthrough(value: String) -> String {
    value
}

fn borrow_name<'a>(name: &'a String) -> &'a String {
    name
}

fn main() {
    let value = String::from("hello");
    {
        let shared = &value;
        take_ref(&value);
    }
    let moved = passthrough(value);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::BorrowShared
                && event.from.as_deref() == Some("value")
                && event.to == "shared"
        }));
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::BorrowEnd
                && event.from.as_deref() == Some("value")
                && event.to == "shared"
        }));
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::BorrowShared
                && event.from.as_deref() == Some("value")
                && event.to == "take_ref::value"
        }));
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::MoveIntoCall
                && event.from.as_deref() == Some("value")
                && event.to == "passthrough::value"
        }));
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::ReturnMove
                && event.from.as_deref() == Some("value")
                && event.to == "return"
        }));
        let borrow_name_scope = report
            .scopes
            .iter()
            .find(|scope| scope.label == "fn borrow_name")
            .unwrap();
        assert_eq!(borrow_name_scope.lifetimes, vec!["'a".to_string()]);
        let parameter = report
            .variables
            .iter()
            .find(|variable| variable.name == "name")
            .unwrap();
        assert_eq!(parameter.lifetime.as_deref(), Some("'a"));
    }

    #[test]
    fn detects_borrow_conflicts() {
        let source = r#"
fn main() {
    let value = String::from("hello");
    let shared = &value;
    let mutable = &mut value;
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(report.events.iter().any(|event| {
            event.kind == OwnershipEventKind::BorrowConflict
                && event.from.as_deref() == Some("value")
                && event.to == "mutable"
        }));
    }

    #[test]
    fn detects_box_new_wrapping() {
        let source = r#"
fn main() {
    let value = String::from("hello");
    let boxed = Box::new(value);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::SmartPointerWrap { wrapper } if wrapper == "Box")
                    && event.from.as_deref() == Some("value")
                    && event.to == "Box<_>"
            }),
            "应当检测到 Box::new 包裹 value"
        );
        assert!(
            report
                .events
                .iter()
                .any(|event| event.kind == OwnershipEventKind::Drop && event.to == "boxed"),
            "boxed 应在作用域结束时 Drop"
        );
    }

    #[test]
    fn detects_rc_new_and_clone() {
        let source = r#"
fn main() {
    let value = String::from("hello");
    let rc1 = Rc::new(value);
    let rc2 = Rc::clone(&rc1);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::SmartPointerWrap { wrapper } if wrapper == "Rc")
                    && event.from.as_deref() == Some("value")
            }),
            "应当检测到 Rc::new 包裹"
        );
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::CloneRefCounted)
                    && event.from.as_deref() == Some("rc1")
            }),
            "应当检测到 Rc::clone 只增加引用计数"
        );
    }

    #[test]
    fn detects_arc_new_and_clone() {
        let source = r#"
fn main() {
    let value = String::from("world");
    let arc1 = Arc::new(value);
    let arc2 = Arc::clone(&arc1);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::SmartPointerWrap { wrapper } if wrapper == "Arc")
                    && event.from.as_deref() == Some("value")
            }),
            " Arc::new "
        );
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::CloneRefCounted)
                    && event.from.as_deref() == Some("arc1")
            }),
            " Arc::clone 只增加引用计数"
        );
    }

    #[test]
    fn detects_rc_method_clone() {
        let source = r#"
fn main() {
    let value = String::from("hello");
    let rc1 = Rc::new(value);
    let rc2 = rc1.clone();
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::CloneRefCounted)
                    && event.from.as_deref() == Some("rc1")
                    && event.to == "rc2"
            }),
            " rc1.clone() 只增加引用计数"
        );
    }

    #[test]
    fn detects_refcell_new_wrapping() {
        let source = r#"
fn main() {
    let value = String::from("inner");
    let cell = RefCell::new(value);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(&event.kind, OwnershipEventKind::SmartPointerWrap { wrapper } if wrapper == "RefCell")
                    && event.from.as_deref() == Some("value")
                    && event.to == "RefCell<_>"
            }),
            " RefCell::new "
        );
    }

    #[test]
    fn detects_refcell_borrow_and_runtime_conflict() {
        let source = r#"
fn main() {
    let value = String::from("inner");
    let cell = RefCell::new(value);
    let shared = cell.borrow();
    let unique = cell.borrow_mut();
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(
                    &event.kind,
                    OwnershipEventKind::InteriorBorrow { is_mutable: false }
                ) && event.from.as_deref() == Some("cell")
                    && event.to == "shared"
            }),
            " RefCell::borrow 内部借用"
        );
        assert!(
            report.events.iter().any(|event| {
                matches!(
                    &event.kind,
                    OwnershipEventKind::InteriorBorrow { is_mutable: true }
                ) && event.from.as_deref() == Some("cell")
                    && event.to == "unique"
            }),
            " RefCell::borrow_mut 可变内部借用"
        );
        assert!(
            report.events.iter().any(|event| {
                event.kind == OwnershipEventKind::BorrowConflict
                    && event.from.as_deref() == Some("cell")
                    && event.to == "unique"
            }),
            "RefCell 内部借用冲突"
        );
    }

    #[test]
    fn detects_cell_new_wrapping() {
        let source = r#"
fn main() {
    let value = 42;
    let cell = Cell::new(value);
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report
                .events
                .iter()
                .any(|event| matches!(&event.kind, OwnershipEventKind::SmartPointerWrap { wrapper } if wrapper == "Cell")),
            " Cell::new "
        );
    }

    #[test]
    fn detects_cell_read_and_write_semantics() {
        let source = r#"
fn main() {
    let value = 1;
    let cell = Cell::new(value);
    let next = 2;
    let old = cell.replace(next);
    let latest = 3;
    cell.set(latest);
    let current = cell.get();
}
"#;

        let report = OwnershipAnalyzer::analyze_source("sample.rs", source).unwrap();
        assert!(
            report.events.iter().any(|event| {
                matches!(
                    &event.kind,
                    OwnershipEventKind::InteriorRead { wrapper } if wrapper == "Cell"
                ) && event.from.as_deref() == Some("cell")
                    && event.to == "old"
            }),
            "Cell::replace 读取旧值"
        );
        assert!(
            report.events.iter().any(|event| {
                event.kind == OwnershipEventKind::MoveIntoCall
                    && event.from.as_deref() == Some("next")
                    && event.to == "cell.replace::value"
            }),
            "新值移动进 Cell::replace"
        );
        assert!(
            report.events.iter().any(|event| {
                event.kind == OwnershipEventKind::MoveIntoCall
                    && event.from.as_deref() == Some("latest")
                    && event.to == "cell.set::value"
            }),
            "新值移动进 Cell::set"
        );
        assert!(
            report.events.iter().any(|event| {
                matches!(
                    &event.kind,
                    OwnershipEventKind::InteriorRead { wrapper } if wrapper == "Cell"
                ) && event.from.as_deref() == Some("cell")
                    && event.to == "current"
            }),
            " Cell::get 读取当前值"
        );
    }
}
