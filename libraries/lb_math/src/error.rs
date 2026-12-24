#[derive(Debug, thiserror::Error)]
pub enum MathError {
    #[error("bin AMM price/fee computation overflowed")]
    Overflow,
}
