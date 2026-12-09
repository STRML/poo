use poo::catalog::Catalog;
use poo::clean::{clean_recorded, CleanOptions, CleanResult, RunContext};
use poo::model::Item;
use poo::schedule::RunLock;

pub fn clean(items: &[Item], catalog: &Catalog, opts: &CleanOptions) -> CleanResult {
    let lock = (!opts.dry_run).then(|| RunLock::try_acquire(&opts.actor).unwrap());
    let context = RunContext { lock: lock.as_ref(), ..Default::default() };
    clean_recorded(items, catalog, opts, None, context).unwrap()
}
