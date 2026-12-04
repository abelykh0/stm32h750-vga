git pull && cargo build --release --target thumbv7em-none-eabihf && probe-rs download --chip STM32H750VBTx target/thumbv7em-none-eabihf/release/stm32h750-blinky
