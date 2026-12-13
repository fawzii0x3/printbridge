use crate::models::*;
use super::PrintEngine;
use anyhow::{Result, Context};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolve a Windows system executable by absolute path under `%SystemRoot%\System32`
/// so a binary planted beside the agent or in the current working directory can
/// never shadow it.
pub(crate) fn system32_exe(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join(relative)
}

#[cfg(windows)]
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::Graphics::Printing::*,
    Win32::Foundation::*,
};

/// Build the single `-print-settings` value SumatraPDF expects.
///
/// Every setting goes into one comma-separated list: SumatraPDF only honours
/// the last `-print-settings` argument, so passing it twice dropped options.
pub(crate) fn sumatra_print_settings(options: &PrintOptions) -> String {
    let mut settings: Vec<String> = Vec::new();
    settings.push(
        match options.scaling {
            ScalingMode::None => "noscale",
            ScalingMode::Fit => "fit",
            ScalingMode::Shrink => "shrink",
        }
        .to_string(),
    );
    settings.push(
        match options.color_mode {
            ColorMode::Color => "color",
            ColorMode::Monochrome | ColorMode::Grayscale => "monochrome",
        }
        .to_string(),
    );
    match options.duplex {
        DuplexMode::None => {}
        DuplexMode::Long => settings.push("duplexlong".to_string()),
        DuplexMode::Short => settings.push("duplexshort".to_string()),
    }
    match options.orientation {
        Some(Orientation::Portrait) => settings.push("portrait".to_string()),
        Some(Orientation::Landscape) => settings.push("landscape".to_string()),
        None => {}
    }
    if let Some(paper) = &options.paper_size {
        settings.push(format!("paper={}", paper));
    }
    if options.copies > 1 {
        settings.push(format!("{}x", options.copies));
    }
    settings.join(",")
}

/// Map `Win32_Printer.PrinterStatus` to our status.
/// 1 Other, 2 Unknown, 3 Idle, 4 Printing, 5 Warming up, 6 Stopped, 7 Offline.
pub(crate) fn map_wmi_printer_status(code: u32) -> PrinterStatus {
    match code {
        4 | 5 => PrinterStatus::Busy,
        6 => PrinterStatus::Error,
        7 => PrinterStatus::Offline,
        _ => PrinterStatus::Ready,
    }
}

/// Parse one data line of `wmic printer get name,default,printerstatus /format:csv`.
/// Columns are `Node,Default,Name,PrinterStatus`; a printer name may itself
/// contain commas.
pub(crate) fn parse_wmic_line(line: &str) -> Option<(String, bool, u32)> {
    let parts: Vec<&str> = line.trim().split(',').collect();
    if parts.len() < 4 {
        return None;
    }
    let is_default = parts[1].trim().eq_ignore_ascii_case("true");
    let name = parts[2..parts.len() - 1].join(",").trim().to_string();
    let status = parts[parts.len() - 1].trim().parse().ok()?;
    if name.is_empty() {
        return None;
    }
    Some((name, is_default, status))
}

/// Keep helper processes from flashing a console window.
fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Windows print engine implementation
pub struct WindowsPrintEngine {
    sumatra_path: Option<std::path::PathBuf>,
}

impl WindowsPrintEngine {
    pub fn new() -> Result<Self> {
        let sumatra_path = Self::find_sumatra();
        Ok(Self { sumatra_path })
    }

    /// Find SumatraPDF executable.
    ///
    /// Checks protected Program Files locations first, then a bundled copy
    /// alongside the executable, and finally absolute entries on `PATH`
    /// (never the current working directory, and without invoking `where`).
    fn find_sumatra() -> Option<PathBuf> {
        // Check common installation paths first so a file dropped beside a
        // standalone agent binary (e.g. in Downloads) cannot shadow an
        // installed SumatraPDF.
        let paths = [
            r"C:\Program Files\SumatraPDF\SumatraPDF.exe",
            r"C:\Program Files (x86)\SumatraPDF\SumatraPDF.exe",
        ];

        for path in paths {
            let p = PathBuf::from(path);
            if p.is_file() {
                return Some(p);
            }
        }

        // Check bundled location
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                let bundled = exe_dir.join("binaries").join("SumatraPDF.exe");
                if bundled.is_file() {
                    return Some(bundled);
                }
                let bundled = exe_dir.join("SumatraPDF.exe");
                if bundled.is_file() {
                    return Some(bundled);
                }
            }
        }

        // Check absolute PATH entries directly (never CWD, no `where.exe`).
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                if !dir.is_absolute() {
                    continue;
                }
                let candidate = dir.join("SumatraPDF.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }

        None
    }

    /// Print a document using SumatraPDF
    fn print_with_sumatra(&self, path: &Path, printer: &str, options: &PrintOptions) -> Result<()> {
        let sumatra = self.sumatra_path.as_ref()
            .ok_or_else(|| anyhow::anyhow!("SumatraPDF not found. Please install SumatraPDF or bundle it with the application."))?;

        let print_settings = sumatra_print_settings(options);

        let mut cmd = Command::new(sumatra);
        cmd.args([
            "-print-to",
            printer,
            "-print-settings",
            &print_settings,
            "-silent",
            "-exit-when-done",
        ]);

        cmd.arg(path.to_string_lossy().as_ref());

        hide_window(&mut cmd);

        let output = cmd.output()
            .context("Failed to execute SumatraPDF")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "SumatraPDF failed ({}): {}",
                output.status,
                stderr.trim()
            );
        }

        Ok(())
    }

    /// Print an image file.
    ///
    /// SumatraPDF opens PNG, JPEG, GIF, BMP and TIFF and applies the same
    /// print settings as for PDFs. Without it, Paint is the fallback: it can
    /// only print one default copy, so copies are repeated and every other
    /// option is ignored (and logged).
    fn print_image(&self, path: &Path, printer: &str, options: &PrintOptions) -> Result<()> {
        if self.sumatra_path.is_some() {
            return self.print_with_sumatra(path, printer, options);
        }

        let ignored = mspaint_ignored_options(options);
        if !ignored.is_empty() {
            log::warn!(
                "SumatraPDF not found; printing the image with Paint, which ignores: {}",
                ignored.join(", ")
            );
        }

        for _ in 0..options.copies.max(1) {
            let mut cmd = Command::new(system32_exe("mspaint.exe"));
            cmd.args(["/pt", &path.to_string_lossy(), printer]);
            hide_window(&mut cmd);

            let output = cmd
                .output()
                .context("Failed to execute mspaint for image printing")?;
            if !output.status.success() {
                // mspaint sometimes returns non-zero even on success.
                log::warn!("mspaint returned {}, but the page may still have printed", output.status);
            }
        }

        Ok(())
    }
}

/// Options Paint (`mspaint /pt`) cannot apply. Copies are not listed: they
/// are honoured by printing repeatedly.
pub(crate) fn mspaint_ignored_options(options: &PrintOptions) -> Vec<&'static str> {
    let mut ignored = Vec::new();
    if options.paper_size.is_some() {
        ignored.push("paperSize");
    }
    if options.orientation.is_some() {
        ignored.push("orientation");
    }
    if !matches!(options.duplex, DuplexMode::None) {
        ignored.push("duplex");
    }
    if !matches!(options.color_mode, ColorMode::Color) {
        ignored.push("colorMode");
    }
    if !matches!(options.scaling, ScalingMode::Shrink) {
        ignored.push("scaling");
    }
    ignored
}

impl PrintEngine for WindowsPrintEngine {
    fn get_printers(&self) -> Result<Vec<PrinterInfo>> {
        let mut printers = Vec::new();

        // wmic is quick but no longer ships with current Windows 11 builds,
        // so a missing or failing wmic falls through to PowerShell.
        let mut wmic = Command::new(system32_exe(r"wbem\WMIC.exe"));
        wmic.args(["printer", "get", "name,default,printerstatus", "/format:csv"]);
        hide_window(&mut wmic);

        if let Ok(output) = wmic.output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                for line in stdout.lines() {
                    if let Some((name, is_default, status_code)) = parse_wmic_line(line) {
                        printers.push(PrinterInfo {
                            name,
                            status: map_wmi_printer_status(status_code),
                            is_default,
                            capabilities: PrinterCapabilities::default(),
                        });
                    }
                }
            }
        }

        if printers.is_empty() {
            let mut powershell = Command::new(system32_exe(r"WindowsPowerShell\v1.0\powershell.exe"));
            powershell.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Printer | Select-Object Name, Default, PrinterStatus | ConvertTo-Json -Compress",
            ]);
            hide_window(&mut powershell);

            let output = powershell
                .output()
                .context("Failed to list printers (neither wmic nor PowerShell is available)")?;
            if !output.status.success() {
                anyhow::bail!(
                    "Failed to list printers: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            let json: serde_json::Value =
                serde_json::from_str(stdout.trim()).unwrap_or(serde_json::Value::Null);
            let items = match json {
                serde_json::Value::Array(arr) => arr,
                serde_json::Value::Null => Vec::new(),
                obj => vec![obj],
            };

            for item in items {
                if let Some(name) = item.get("Name").and_then(|v| v.as_str()) {
                    let status_code = item
                        .get("PrinterStatus")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32;
                    printers.push(PrinterInfo {
                        name: name.to_string(),
                        status: map_wmi_printer_status(status_code),
                        is_default: item
                            .get("Default")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        capabilities: PrinterCapabilities::default(),
                    });
                }
            }
        }

        Ok(printers)
    }

    fn print_document(&self, path: &Path, printer: &str, options: &PrintOptions) -> Result<()> {
        let ext = path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        match ext.as_str() {
            "pdf" => self.print_with_sumatra(path, printer, options),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tiff" | "tif" => {
                self.print_image(path, printer, options)
            }
            _ => anyhow::bail!("Unsupported document type: {}", ext),
        }
    }

    fn print_raw(&self, data: &[u8], printer: &str) -> Result<()> {
        #[cfg(windows)]
        unsafe {
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;

            // Convert printer name to wide string
            let printer_wide: Vec<u16> = OsStr::new(printer)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            // Open printer
            let mut printer_handle = HANDLE::default();
            let printer_name = PCWSTR::from_raw(printer_wide.as_ptr());

            OpenPrinterW(
                printer_name,
                &mut printer_handle,
                None,
            ).map_err(|e| anyhow::anyhow!("Failed to open printer {}: {}", printer, e))?;

            // Set up document info
            let mut doc_name: Vec<u16> = OsStr::new("PrintBridge Raw Document")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut data_type: Vec<u16> = OsStr::new("RAW")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let doc_info = DOC_INFO_1W {
                pDocName: PWSTR::from_raw(doc_name.as_mut_ptr()),
                pOutputFile: PWSTR::null(),
                pDatatype: PWSTR::from_raw(data_type.as_mut_ptr()),
            };

            // Start document
            let job_id = StartDocPrinterW(printer_handle, 1, &doc_info as *const _ as *const _);
            if job_id == 0 {
                let _ = ClosePrinter(printer_handle);
                anyhow::bail!("Failed to start print document");
            }

            // Start page
            if !StartPagePrinter(printer_handle).as_bool() {
                let _ = EndDocPrinter(printer_handle);
                let _ = ClosePrinter(printer_handle);
                anyhow::bail!("Failed to start print page");
            }

            // Write data. WritePrinter takes a u32 length and may accept
            // less than it was given, so send in bounded pieces until done.
            const CHUNK: usize = 1024 * 1024;
            let mut total_written: usize = 0;
            while total_written < data.len() {
                let end = usize::min(total_written + CHUNK, data.len());
                let piece = &data[total_written..end];
                let mut bytes_written: u32 = 0;
                let ok = WritePrinter(
                    printer_handle,
                    piece.as_ptr() as *const _,
                    piece.len() as u32,
                    &mut bytes_written,
                ).as_bool();
                if !ok || bytes_written == 0 {
                    let _ = EndPagePrinter(printer_handle);
                    let _ = EndDocPrinter(printer_handle);
                    let _ = ClosePrinter(printer_handle);
                    anyhow::bail!(
                        "Failed to write to printer ({} of {} bytes sent)",
                        total_written,
                        data.len()
                    );
                }
                total_written += bytes_written as usize;
            }
            let bytes_written = total_written;

            // End page and document
            let _ = EndPagePrinter(printer_handle);
            let _ = EndDocPrinter(printer_handle);
            let _ = ClosePrinter(printer_handle);

            log::info!("Sent {} bytes to printer {}", bytes_written, printer);
            Ok(())
        }

        #[cfg(not(windows))]
        {
            let _ = (data, printer);
            anyhow::bail!("Raw printing not yet supported on this platform")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_settings_are_one_list() {
        let options = PrintOptions {
            scaling: ScalingMode::Fit,
            color_mode: ColorMode::Grayscale,
            copies: 3,
            paper_size: Some("A4".into()),
            orientation: Some(Orientation::Landscape),
            duplex: DuplexMode::Short,
        };
        assert_eq!(
            sumatra_print_settings(&options),
            "fit,monochrome,duplexshort,landscape,paper=A4,3x"
        );
        assert_eq!(sumatra_print_settings(&PrintOptions::default()), "shrink,color");
    }

    #[test]
    fn paint_fallback_reports_what_it_cannot_apply() {
        assert!(mspaint_ignored_options(&PrintOptions::default()).is_empty());
        let copies_only = PrintOptions { copies: 4, ..PrintOptions::default() };
        assert!(mspaint_ignored_options(&copies_only).is_empty());
        let options = PrintOptions {
            scaling: ScalingMode::None,
            color_mode: ColorMode::Monochrome,
            copies: 2,
            paper_size: Some("A5".into()),
            orientation: Some(Orientation::Portrait),
            duplex: DuplexMode::Long,
        };
        assert_eq!(
            mspaint_ignored_options(&options),
            ["paperSize", "orientation", "duplex", "colorMode", "scaling"]
        );
    }

    #[test]
    fn wmi_status_codes() {
        assert_eq!(map_wmi_printer_status(3), PrinterStatus::Ready);
        assert_eq!(map_wmi_printer_status(4), PrinterStatus::Busy);
        assert_eq!(map_wmi_printer_status(6), PrinterStatus::Error);
        assert_eq!(map_wmi_printer_status(7), PrinterStatus::Offline);
    }

    #[test]
    fn wmic_lines() {
        assert_eq!(parse_wmic_line("Node,Default,Name,PrinterStatus"), None);
        assert_eq!(
            parse_wmic_line("PC1,TRUE,HP LaserJet Pro,3\r"),
            Some(("HP LaserJet Pro".to_string(), true, 3))
        );
        assert_eq!(
            parse_wmic_line("PC1,FALSE,Label, Shipping (ZPL),7"),
            Some(("Label, Shipping (ZPL)".to_string(), false, 7))
        );
        assert_eq!(parse_wmic_line(""), None);
    }
}
