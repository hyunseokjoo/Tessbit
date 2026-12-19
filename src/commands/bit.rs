use super::workspace;
use futures_executor::block_on;
use tessbit::Result;

pub fn bit(name: String, enabled: bool) -> Result<()> {
    block_on(workspace()?.set_bit_enabled(&name, enabled))
}
