use clap::Parser;
use ownership_visualizer::analyzer::OwnershipAnalyzer;
use ownership_visualizer::cli::Cli;
use ownership_visualizer::error::AppError;

fn main() -> Result<(), AppError> {
    // 命令行解析后的参数
    let cli = Cli::parse();
    // 输入 Rust 文件生成的所有权分析
    let report = OwnershipAnalyzer::analyze_file(&cli.input)?;

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.render_human());
    }

    Ok(())
}
