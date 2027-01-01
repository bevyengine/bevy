mod combinator_system;
mod dyn_param;
mod param_set;
mod resource_params;

use combinator_system::*;
use criterion::criterion_group;
use dyn_param::*;
use param_set::*;
use resource_params::*;

criterion_group!(
    benches,
    combinator_system,
    dyn_param,
    param_set,
    resource_params
);
