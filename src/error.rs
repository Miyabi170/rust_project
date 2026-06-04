use std::io;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("读取源文件失败: {0}")]
    Io(#[from] io::Error),
    #[error("解析 Rust 源码失败: {0}")]
    Parse(#[from] syn::Error),
    #[error("序列化分析结果失败: {0}")]
    Serialize(#[from] serde_json::Error),
}
