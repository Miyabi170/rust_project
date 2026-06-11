# Ownership Visualizer

Rust 所有权可视化分析工具 — 静态分析 Rust 源代码，追踪变量创建、移动、借用、Drop 等所有权事件，帮助理解 Rust 的所有权系统。

## 功能

- 解析 Rust 源文件，提取所有权事件序列
- 追踪：Create（创建）、Move（移动）、BorrowShared（不可变借用）、BorrowMutable（可变借用）、BorrowEnd（借用结束）、BorrowConflict（借用冲突）、MoveIntoCall（函数调用转移）、ReturnMove（返回转移）、Drop
- 支持智能指针语义：`Box`、`Rc`、`Arc`、`RefCell`、`Cell`
- 支持生命周期标注分析与展示
- 两种输出模式：人类可读中文文本 / JSON

## 编译与运行

```bash
# 编译
cargo build --release

# 运行（人类可读输出）
cargo run -- examples/sample.rs

# JSON 输出
cargo run -- examples/sample.rs --json
```

## 依赖

| 依赖 | 用途 |
|---|---|
| `clap` | 命令行参数解析 |
| `syn` | Rust 源码解析（AST） |
| `proc-macro2` | 源码位置信息 |
| `serde` / `serde_json` | JSON 序列化 |
| `thiserror` | 错误类型派生 |
| `quote` | TokenStream 格式化 |

## 项目结构

```
src/
├── main.rs      # 入口：解析 CLI，调用分析器，输出结果
├── lib.rs       # 模块声明
├── cli.rs       # 命令行参数定义（clap derive）
├── error.rs     # 错误类型定义（thiserror）
├── model.rs     # 数据模型：作用域、变量、所有权事件、报告 & 人类可读渲染
└── analyzer.rs  # 核心分析引擎：syn Visitor 遍历 AST，构建事件序列
```

## 测试

```bash
cargo test          # 运行全部 14 个测试
cargo fmt           # 代码格式化
cargo clippy        # 静态检查
```
