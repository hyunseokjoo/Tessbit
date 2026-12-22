use crate::{Filtered, Mode, Result};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Toggle {
    CompressionLogs,
    CompressionJson,
}

impl Toggle {
    pub fn name(self) -> &'static str {
        match self {
            Self::CompressionLogs => "compression.logs",
            Self::CompressionJson => "compression.json",
        }
    }

    pub fn for_mode(mode: Mode) -> Option<Self> {
        match mode {
            Mode::Logs | Mode::Text => Some(Self::CompressionLogs),
            Mode::Json => Some(Self::CompressionJson),
            _ => None,
        }
    }
}

impl TryFrom<&str> for Toggle {
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn try_from(name: &str) -> Result<Self> {
        match name {
            "compression.logs" => Ok(Self::CompressionLogs),
            "compression.json" => Ok(Self::CompressionJson),
            _ => Err(format!("unknown Bit: {name}").into()),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BitPolicy {
    disabled: BTreeSet<Toggle>,
}

impl BitPolicy {
    pub fn is_enabled(&self, bit: Toggle) -> bool {
        !self.disabled.contains(&bit)
    }

    pub fn set_enabled(&mut self, bit: Toggle, enabled: bool) {
        if enabled {
            self.disabled.remove(&bit);
        } else {
            self.disabled.insert(bit);
        }
    }

    pub fn filter_with<R: Read, W: Write>(
        &self,
        mode: Mode,
        input: R,
        output: W,
        enabled_filter: impl FnOnce(Mode, R, W) -> io::Result<Filtered>,
    ) -> io::Result<Filtered> {
        match Toggle::for_mode(mode) {
            Some(bit) if !self.is_enabled(bit) => crate::filter(Mode::Pass, input, output),
            _ => enabled_filter(mode, input, output),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_modes_default_to_enabled() {
        let policy = BitPolicy::default();
        for (mode, name) in [
            (Mode::Logs, "compression.logs"),
            (Mode::Text, "compression.logs"),
            (Mode::Json, "compression.json"),
        ] {
            let bit = Toggle::for_mode(mode).unwrap();
            assert_eq!(bit.name(), name);
            assert_eq!(Toggle::try_from(name).unwrap(), bit);
            assert!(policy.is_enabled(bit));
        }
        assert_eq!(Toggle::for_mode(Mode::Pass), None);
        for name in [
            "",
            "logs",
            "compression.pass",
            "Compression.logs",
            "compression.logs ",
        ] {
            assert!(Toggle::try_from(name).is_err());
        }
    }

    #[test]
    fn repeated_target_states_leave_the_other_mode_unchanged() {
        for bit in [Toggle::CompressionLogs, Toggle::CompressionJson] {
            let mut policy = BitPolicy::default();
            for _ in 0..2 {
                policy.set_enabled(bit, false);
            }
            for other in [Toggle::CompressionLogs, Toggle::CompressionJson] {
                assert_eq!(policy.is_enabled(other), other != bit);
            }
            for _ in 0..2 {
                policy.set_enabled(bit, true);
            }
            assert_eq!(policy, BitPolicy::default());
        }
    }

    #[test]
    fn disabled_modes_preserve_arbitrary_bytes_and_counts() {
        for mode in [Mode::Logs, Mode::Json] {
            let mut policy = BitPolicy::default();
            policy.set_enabled(Toggle::for_mode(mode).unwrap(), false);
            for bytes in [
                &b""[..],
                b"\xff\0\r\n",
                b"repeat\nrepeat\n",
                b"{ \"a\": 1 }\n",
            ] {
                let mut output = Vec::new();
                let result = policy
                    .filter_with(mode, bytes, &mut output, |_, _, _| {
                        panic!("disabled filters must bypass transformation and cache")
                    })
                    .unwrap();
                assert_eq!(output, bytes);
                assert_eq!(result.bytes.input_bytes, bytes.len() as u64);
                assert_eq!(result.bytes.output_bytes, bytes.len() as u64);
            }
        }
    }
}
