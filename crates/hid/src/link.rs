//! Raw HID links. Device protocols talk to a [`Link`], which is either a real
//! hidapi handle or a mock in tests.
//!
//! Ported from `orbit-gravastar/src/hid.rs` (MIT).

use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// One open HID interface.
pub trait Link {
    /// Send an output report.
    fn write(&mut self, report_id: u8, data: &[u8]) -> Result<()>;
    /// Next input report payload (without report id), or `None` after `timeout`.
    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>>;
    /// Numbered HID **feature** report request/response (control endpoint),
    /// used by the khub916 wired protocol. `payload` excludes the report id;
    /// the returned bytes also exclude it. The default implementation reports
    /// the transport as unsupported.
    ///
    /// Note: hidapi's `get_feature_report` has no timeout; real implementations
    /// may block until the device answers.
    fn feature_exchange(
        &mut self,
        _report_id: u8,
        _payload: &[u8],
        _timeout: Duration,
    ) -> Result<Option<Vec<u8>>> {
        Err(anyhow::anyhow!(
            "this HID link does not support feature reports"
        ))
    }
    /// Send a numbered HID **feature** report without reading a response
    /// (fire-and-forget). Used by the khub916 screen commands (cmd 11/12/13),
    /// which the vendor driver never reads replies for — blocking on
    /// `get_feature_report` there could hang on write-only interfaces.
    /// The default implementation reports the transport as unsupported.
    fn feature_write(&mut self, _report_id: u8, _payload: &[u8]) -> Result<()> {
        Err(anyhow::anyhow!(
            "this HID link does not support feature-report writes"
        ))
    }
}

pub struct HidLink {
    dev: hidapi::HidDevice,
    /// The device uses numbered reports, so hidapi puts the report id in byte 0 of reads.
    numbered: bool,
}

impl HidLink {
    pub fn new(dev: hidapi::HidDevice, numbered: bool) -> Self {
        Self { dev, numbered }
    }
}

/// Strip the report-id byte from a numbered read. `n` bytes were read
/// into `buf`; a lone report-id byte yields an empty payload.
pub fn strip_report_id(buf: &[u8], n: usize, numbered: bool) -> Vec<u8> {
    let n = n.min(buf.len());
    if numbered && n >= 1 {
        buf[1..n].to_vec()
    } else {
        buf[..n].to_vec()
    }
}

impl Link for HidLink {
    fn write(&mut self, report_id: u8, data: &[u8]) -> Result<()> {
        let mut buf = Vec::with_capacity(data.len() + 1);
        buf.push(report_id);
        buf.extend_from_slice(data);
        self.dev.write(&buf)?;
        Ok(())
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let mut buf = [0u8; 1025];
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let n = self.dev.read_timeout(&mut buf, ms)?;
        Ok(match n {
            0 => None,
            _ => Some(strip_report_id(&buf, n, self.numbered)),
        })
    }

    fn feature_exchange(
        &mut self,
        report_id: u8,
        payload: &[u8],
        _timeout: Duration,
    ) -> Result<Option<Vec<u8>>> {
        // hidapi wants the report id as buffer byte 0 on both calls.
        let mut buf = Vec::with_capacity(payload.len() + 1);
        buf.push(report_id);
        buf.extend_from_slice(payload);
        self.dev
            .send_feature_report(&buf)
            .context("feature report send failed")?;
        let mut out = vec![0u8; buf.len()];
        out[0] = report_id;
        // Blocking control transfer: the khub916 firmware answers every
        // feature request, so no timeout is available or needed here.
        let n = self
            .dev
            .get_feature_report(&mut out)
            .context("feature report get failed")?;
        // Byte 0 of `out` is the report id; strip it like `read` does.
        Ok(Some(if n > 1 {
            out[1..n].to_vec()
        } else {
            Vec::new()
        }))
    }

    fn feature_write(&mut self, report_id: u8, payload: &[u8]) -> Result<()> {
        // Same wire format as `feature_exchange`'s send half: hidapi wants
        // the report id as buffer byte 0. No `get_feature_report` follows.
        let mut buf = Vec::with_capacity(payload.len() + 1);
        buf.push(report_id);
        buf.extend_from_slice(payload);
        self.dev
            .send_feature_report(&buf)
            .context("feature report send failed")?;
        Ok(())
    }
}

/// Upper bound on stale reports discarded before a transfer. A device
/// (or a misbehaving driver) that streams input reports forever must not
/// wedge the caller in the flush loop: past the cap the transfer fails
/// loudly instead of spinning.
pub const MAX_STALE_FLUSH_REPORTS: usize = 256;
/// Wall-clock budget for the stale-input flush, same reasoning.
pub const STALE_FLUSH_BUDGET: Duration = Duration::from_millis(100);

/// Discard pending input reports, capped by count AND time. Returns how
/// many were discarded; errors when either cap is exceeded (the queue
/// never drains — proceeding would mix stale reports into the answer).
pub fn flush_stale_input(
    link: &mut dyn Link,
    max_reports: usize,
    budget: Duration,
) -> Result<usize> {
    let deadline = Instant::now() + budget;
    let mut flushed = 0usize;
    loop {
        if flushed >= max_reports {
            // One more probe: only fail if the queue is still non-empty.
            if link.read(Duration::ZERO)?.is_some() {
                anyhow::bail!(
                    "stale-input flush exceeded {max_reports} reports — device is flooding input"
                );
            }
            return Ok(flushed);
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "stale-input flush exceeded {}ms budget after {flushed} reports",
                budget.as_millis()
            );
        }
        match link.read(Duration::ZERO)? {
            Some(_) => flushed += 1,
            None => return Ok(flushed),
        }
    }
}

/// Sends one report and waits for an input report that `accept` recognises as
/// the answer. Stale reports that arrived earlier are discarded first.
pub fn transfer(
    link: &mut dyn Link,
    report_id: u8,
    payload: &[u8],
    timeout: Duration,
    accept: impl Fn(&[u8]) -> bool,
) -> Result<Option<Vec<u8>>> {
    flush_stale_input(link, MAX_STALE_FLUSH_REPORTS, STALE_FLUSH_BUDGET)?;
    link.write(report_id, payload)?;
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        match link.read(deadline - now)? {
            Some(report) if accept(&report) => return Ok(Some(report)),
            Some(_) => continue,
            None => return Ok(None),
        }
    }
}

/// Sends one report, then reads exactly `count` input reports under a single
/// shared `timeout` deadline. Pending input is flushed first, exactly like
/// [`transfer`]. Returns `Ok(None)` when the deadline expires before all
/// `count` reports arrive; `Ok(Some)` yields exactly `count` reports in
/// arrival order. Any link error aborts with `Err`.
///
/// Unlike [`transfer`], no `accept` predicate is applied: callers whose
/// responses span several reports (or carry no report/transaction id) read a
/// fixed report count and validate the concatenated stream themselves.
pub fn transfer_exact(
    link: &mut dyn Link,
    report_id: u8,
    payload: &[u8],
    count: usize,
    timeout: Duration,
) -> Result<Option<Vec<Vec<u8>>>> {
    flush_stale_input(link, MAX_STALE_FLUSH_REPORTS, STALE_FLUSH_BUDGET)?;
    link.write(report_id, payload)?;
    let deadline = Instant::now() + timeout;
    let mut reports = Vec::with_capacity(count);
    for _ in 0..count {
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        match link.read(deadline - now)? {
            Some(report) => reports.push(report),
            None => return Ok(None),
        }
    }
    Ok(Some(reports))
}

/// The device did not answer in time. Distinguishes timeouts from OS errors,
/// which mean the handle is stale and the device must be reopened.
#[derive(Debug)]
pub struct NoAnswer(pub String);

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no answer to {}", self.0)
    }
}

impl std::error::Error for NoAnswer {}

#[cfg(test)]
mod tests {
    use super::*;

    struct FloodLink {
        remaining: usize,
    }
    impl Link for FloodLink {
        fn write(&mut self, _: u8, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _: Duration) -> Result<Option<Vec<u8>>> {
            if self.remaining == 0 {
                Ok(None)
            } else {
                self.remaining -= 1;
                Ok(Some(vec![0xAA]))
            }
        }
    }

    #[test]
    fn flush_drains_finite_queue() {
        let mut link = FloodLink { remaining: 3 };
        assert_eq!(
            flush_stale_input(&mut link, 256, Duration::from_secs(1)).unwrap(),
            3
        );
    }

    #[test]
    fn flush_caps_flooding_device_by_count() {
        let mut link = FloodLink {
            remaining: usize::MAX,
        };
        let err = flush_stale_input(&mut link, 16, Duration::from_secs(60)).unwrap_err();
        assert!(err.to_string().contains("flooding"), "{err}");
    }

    #[test]
    fn flush_caps_by_time_budget() {
        let mut link = FloodLink {
            remaining: usize::MAX,
        };
        let err = flush_stale_input(&mut link, usize::MAX, Duration::ZERO).unwrap_err();
        assert!(err.to_string().contains("budget"), "{err}");
    }

    #[test]
    fn strip_report_id_numbered_and_plain() {
        let buf = [0x13u8, 1, 2, 3];
        assert_eq!(strip_report_id(&buf, 4, true), vec![1, 2, 3]);
        assert_eq!(strip_report_id(&buf, 4, false), vec![0x13, 1, 2, 3]);
        assert!(strip_report_id(&buf, 1, true).is_empty());
        assert_eq!(strip_report_id(&buf, 99, true), vec![1, 2, 3]);
    }
}
