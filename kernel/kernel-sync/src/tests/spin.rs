use super::utils;
use crate::RawSpinMutex;

#[test]
fn exclusion() {
    utils::exclusion::<RawSpinMutex>();
}
