//! CUPS print engine for macOS and Linux, driven through `lpstat` and `lp`.

use super::PrintEngine;
use crate::models::*;
use anyhow::{bail, Context, Result};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub struct CupsPrintEngine;

impl CupsPrintEngine {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
}

/// `lp`/`lpstat` with a fixed locale so their output can be parsed.
fn cups_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("LC_ALL", "C").env("LANG", "C");
    cmd
}

/// CUPS destination names never contain spaces, slashes or `#`, and a
/// leading dash would be read as an option.
fn check_printer_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with('-')
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == '#');
    if !ok {
        bail!("Invalid printer name: {:?}", name);
    }
    Ok(())
}

/// Printer names from `lpstat -e` (one destination per line).
fn parse_destinations(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Default destination from `lpstat -d`.
fn parse_default(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .find_map(|l| l.split_once("default destination:"))
        .map(|(_, name)| name.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// Status of one printer from the `lpstat -p` listing.
fn parse_status(stdout: &str, name: &str) -> PrinterStatus {
    let prefix = format!("printer {} ", name);
    match stdout.lines().find(|l| l.starts_with(&prefix)) {
        Some(line) if line.contains("disabled") => PrinterStatus::Offline,
        Some(line) if line.contains("now printing") => PrinterStatus::Busy,
        _ => PrinterStatus::Ready,
    }
}

/// `lp` arguments for a rendered document.
fn lp_arguments(printer: &str, options: &PrintOptions) -> Vec<String> {
    let mut args = vec![
        "-d".to_string(),
        printer.to_string(),
        "-n".to_string(),
        options.copies.to_string(),
    ];
    let mut opt = |value: String| {
        args.push("-o".to_string());
        args.push(value);
    };
    match options.scaling {
        ScalingMode::Fit => opt("print-scaling=fit".into()),
        ScalingMode::Shrink => opt("print-scaling=auto".into()),
        ScalingMode::None => opt("print-scaling=none".into()),
    }
    if options.color_mode != ColorMode::Color {
        opt("print-color-mode=monochrome".into());
    }
    if let Some(paper) = &options.paper_size {
        opt(format!("media={}", paper));
    }
    match options.orientation {
        Some(Orientation::Portrait) => opt("orientation-requested=3".into()),
        Some(Orientation::Landscape) => opt("orientation-requested=4".into()),
        None => {}
    }
    match options.duplex {
        DuplexMode::None => {}
        DuplexMode::Long => opt("sides=two-sided-long-edge".into()),
        DuplexMode::Short => opt("sides=two-sided-short-edge".into()),
    }
    args
}

fn run(mut cmd: Command, what: &str) -> Result<String> {
    let output = cmd
        .output()
        .with_context(|| format!("Failed to run {} (is CUPS installed?)", what))?;
    if !output.status.success() {
        bail!(
            "{} failed: {}",
            what,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl PrintEngine for CupsPrintEngine {
    fn get_printers(&self) -> Result<Vec<PrinterInfo>> {
        let mut list = cups_command("lpstat");
        list.arg("-e");
        // lpstat exits non-zero when no destination is configured.
        let names = match list.output().context("Failed to run lpstat (is CUPS installed?)")? {
            out if out.status.success() => parse_destinations(&String::from_utf8_lossy(&out.stdout)),
            _ => return Ok(Vec::new()),
        };

        let mut default_cmd = cups_command("lpstat");
        default_cmd.arg("-d");
        let default = run(default_cmd, "lpstat").ok().and_then(|s| parse_default(&s));

        let mut status_cmd = cups_command("lpstat");
        status_cmd.arg("-p");
        let statuses = run(status_cmd, "lpstat").unwrap_or_default();

        Ok(names
            .into_iter()
            .map(|name| PrinterInfo {
                status: parse_status(&statuses, &name),
                is_default: default.as_deref() == Some(name.as_str()),
                capabilities: PrinterCapabilities::default(),
                name,
            })
            .collect())
    }

    fn print_document(&self, path: &Path, printer: &str, options: &PrintOptions) -> Result<()> {
        check_printer_name(printer)?;
        let mut cmd = cups_command("lp");
        cmd.args(lp_arguments(printer, options));
        // Fix the document MIME type so CUPS cannot auto-sniff mislabelled
        // bytes (e.g. printer escape sequences) as raw passthrough.
        if let Some(ct) = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(ContentType::from_extension)
            .filter(|c| !c.is_raw())
        {
            cmd.args(["-o", &format!("document-format={}", ct.mime())]);
        }
        cmd.arg("--").arg(path);
        run(cmd, "lp").map(|_| ())
    }

    fn print_raw(&self, data: &[u8], printer: &str) -> Result<()> {
        check_printer_name(printer)?;
        let mut child = cups_command("lp")
            .args(["-d", printer, "-o", "raw"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Failed to run lp (is CUPS installed?)")?;
        child
            .stdin
            .take()
            .context("lp stdin unavailable")?
            .write_all(data)
            .context("Failed to send data to lp")?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!("lp failed: {}", String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lpstat_output() {
        assert_eq!(parse_destinations("HP_LaserJet\nZebra_ZT410\n\n"), vec!["HP_LaserJet", "Zebra_ZT410"]);
        assert_eq!(parse_default("system default destination: HP_LaserJet\n").as_deref(), Some("HP_LaserJet"));
        assert_eq!(parse_default("no system default destination\n"), None);

        let p = "printer HP_LaserJet is idle.  enabled since Mon\nprinter Zebra_ZT410 disabled since Tue -\n\treason unknown\nprinter Busy_One now printing Busy_One-12.  enabled since Wed\n";
        assert_eq!(parse_status(p, "HP_LaserJet"), PrinterStatus::Ready);
        assert_eq!(parse_status(p, "Zebra_ZT410"), PrinterStatus::Offline);
        assert_eq!(parse_status(p, "Busy_One"), PrinterStatus::Busy);
        assert_eq!(parse_status(p, "Unknown"), PrinterStatus::Ready);
    }

    #[test]
    fn rejects_option_like_printer_names() {
        assert!(check_printer_name("HP_LaserJet").is_ok());
        assert!(check_printer_name("-oraw").is_err());
        assert!(check_printer_name("a b").is_err());
        assert!(check_printer_name("").is_err());
    }

    #[test]
    fn builds_lp_arguments() {
        let options = PrintOptions {
            scaling: ScalingMode::Fit,
            color_mode: ColorMode::Grayscale,
            copies: 3,
            paper_size: Some("A4".into()),
            orientation: Some(Orientation::Landscape),
            duplex: DuplexMode::Long,
        };
        assert_eq!(
            lp_arguments("HP", &options).join(" "),
            "-d HP -n 3 -o print-scaling=fit -o print-color-mode=monochrome -o media=A4 -o orientation-requested=4 -o sides=two-sided-long-edge"
        );
        assert_eq!(
            lp_arguments("HP", &PrintOptions::default()).join(" "),
            "-d HP -n 1 -o print-scaling=auto"
        );
    }

    /// Talks to the CUPS installation of the machine running the test:
    /// `cargo test -- --ignored --nocapture real_cups`
    #[test]
    #[ignore]
    fn real_cups_lists_printers() {
        let printers = CupsPrintEngine::new().unwrap().get_printers().unwrap();
        println!("{:#?}", printers);
        for printer in &printers {
            assert!(check_printer_name(&printer.name).is_ok());
        }
    }
}
