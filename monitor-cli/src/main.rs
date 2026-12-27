//! 薄壳：只负责进程参数与退出码，不承载任何业务逻辑。

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = monitor_cli::execute(&args);
    if !outcome.stdout.is_empty() {
        print!("{}", outcome.stdout);
    }
    if !outcome.stderr.is_empty() {
        eprint!("{}", outcome.stderr);
    }
    std::process::exit(outcome.exit_code);
}
