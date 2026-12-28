use std::fs::File;
use std::io;
use std::io::Write;
use std::path::PathBuf;

use clap::ValueEnum;
use clap::Parser;

#[derive(Clone, Copy, ValueEnum)]
enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get    => "GET",
            Self::Head   => "HEAD",
            Self::Post   => "POST",
            Self::Put    => "PUT",
            Self::Patch  => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Parser)]
#[command(about = "Fetch resources over HTTP/HTTPS")]
struct Args {
    url: String,

    #[arg(short = 'X', long, value_enum, default_value = "get")]
    method: Method,

    #[arg(short, long)]
    output: Option<PathBuf>,

    #[arg(short = 'H', long)]
    header: Vec<String>,

    #[arg(short, long)]
    data: Option<String>,

    #[arg(short, long)]
    verbose: bool,
}

fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();

    let mut request = ureq::http::Request::builder()
        .method(args.method.as_str())
        .uri(&args.url);

    for header in &args.header {
        let (name, value) = header
            .split_once(':')
            .ok_or("invalid header: expected Name: Value")?;

        request = request.header(name.trim(), value.trim());
    }

    let request = request.body(args.data.as_deref().unwrap_or("").as_bytes())?;

    let mut response = agent.run(request)?;

    if args.verbose {
        eprintln!("{:?} {}", response.version(), response.status());
        for (name, value) in response.headers() {
            eprintln!("{}: {}", name, String::from_utf8_lossy(value.as_bytes()));
        }
    }

    let mut output: Box<dyn Write> = match args.output {
        Some(path) => Box::new(File::create(path)?),
        None => Box::new(io::stdout().lock()),
    };

    io::copy(&mut response.body_mut().as_reader(), &mut output)?;
    output.flush()?;
    Ok(())
}

fn main() {
    if let Err(err) = run(Args::parse()) {
        eprintln!("fetch: {err}");
        std::process::exit(1);
    }
}
