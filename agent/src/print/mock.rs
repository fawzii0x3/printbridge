//! An in-memory print engine. It backs the integration tests and the
//! `mock_agent` example, which lets you develop against the SDK without a
//! printer (or on a platform the real engines do not cover).

use super::PrintEngine;
use crate::models::*;
use anyhow::Result;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// What the mock engine was asked to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockPrint {
    pub printer: String,
    pub raw: bool,
    pub bytes: Vec<u8>,
    pub copies: u32,
}

/// Printer names with special behaviour.
pub const MOCK_DEFAULT_PRINTER: &str = "Mock Laser";
pub const MOCK_LABEL_PRINTER: &str = "Mock Label";
/// Every job sent here fails.
pub const MOCK_BROKEN_PRINTER: &str = "Mock Broken";
/// Fails the first attempt for each document, then succeeds.
pub const MOCK_FLAKY_PRINTER: &str = "Mock Flaky";

#[derive(Default)]
pub struct MockPrintEngine {
    printed: Mutex<Vec<MockPrint>>,
    flaky_seen: Mutex<Vec<Vec<u8>>>,
    attempts: std::sync::atomic::AtomicUsize,
    delay: Duration,
}

impl MockPrintEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Make every print take this long, to exercise cancellation.
    pub fn with_delay(delay: Duration) -> Self {
        Self {
            delay,
            ..Self::default()
        }
    }

    /// Everything printed so far, in order.
    pub fn printed(&self) -> Vec<MockPrint> {
        self.printed.lock().unwrap().clone()
    }

    /// Print calls made so far, including the ones that failed.
    pub fn attempts(&self) -> usize {
        self.attempts.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn record(&self, printer: &str, raw: bool, bytes: Vec<u8>, copies: u32) -> Result<()> {
        self.attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(self.delay);
        if printer == MOCK_BROKEN_PRINTER {
            anyhow::bail!("Printer is out of paper");
        }
        if printer == MOCK_FLAKY_PRINTER {
            let mut seen = self.flaky_seen.lock().unwrap();
            if !seen.contains(&bytes) {
                seen.push(bytes);
                anyhow::bail!("Printer jammed");
            }
        }
        self.printed.lock().unwrap().push(MockPrint {
            printer: printer.to_string(),
            raw,
            bytes,
            copies,
        });
        Ok(())
    }
}

impl PrintEngine for MockPrintEngine {
    fn get_printers(&self) -> Result<Vec<PrinterInfo>> {
        Ok([
            MOCK_DEFAULT_PRINTER,
            MOCK_LABEL_PRINTER,
            MOCK_BROKEN_PRINTER,
            MOCK_FLAKY_PRINTER,
        ]
        .iter()
        .map(|name| PrinterInfo {
            name: name.to_string(),
            status: if *name == MOCK_BROKEN_PRINTER {
                PrinterStatus::Error
            } else {
                PrinterStatus::Ready
            },
            is_default: *name == MOCK_DEFAULT_PRINTER,
            capabilities: PrinterCapabilities {
                color: *name == MOCK_DEFAULT_PRINTER,
                duplex: *name == MOCK_DEFAULT_PRINTER,
                paper_sizes: vec!["A4".into(), "Letter".into()],
            },
        })
        .collect())
    }

    fn print_document(&self, path: &Path, printer: &str, options: &PrintOptions) -> Result<()> {
        // Like the real engines, pick the renderer from the file extension.
        let renderable = super::detect_content_type(path)
            .map(|c| !c.is_raw())
            .unwrap_or(false);
        if !renderable {
            anyhow::bail!(
                "Unsupported document type: {}",
                super::get_extension(path).unwrap_or_default()
            );
        }
        let bytes = std::fs::read(path)?;
        self.record(printer, false, bytes, options.copies)
    }

    fn print_raw(&self, data: &[u8], printer: &str) -> Result<()> {
        self.record(printer, true, data.to_vec(), 1)
    }
}
