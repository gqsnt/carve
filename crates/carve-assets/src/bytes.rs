use anyhow::{Context, Result, ensure};

pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len).context("truncated record")?;
        self.0 = tail;
        Ok(head)
    }
    pub fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn dword(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn c_str(&mut self) -> Result<&'a str> {
        let len = self
            .0
            .iter()
            .position(|&b| b == 0)
            .context("missing string terminator")?;
        ensure!(len <= 1024, "name too long");
        Ok(std::str::from_utf8(&self.take(len + 1)?[..len])?)
    }
}
