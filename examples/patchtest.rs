//! Test for db::patch: rescan a folder and remove an entry as deleted.
use rustreesize::{db, scan};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (dbp, mode, id, path) = (&a[1], &a[2], a[3].parse::<i64>().unwrap(), a.get(4));
    let p = std::path::Path::new(dbp);
    match mode.as_str() {
        "rescan" => {
            let st = scan::Stats::default();
            let log = scan::Logger::new(None).unwrap();
            let (recs, _) = scan::scan_with(path.unwrap(), 4, true, &log, false, &st).unwrap();
            let agg = db::aggregate(&recs);
            db::patch(p, id, Some((&recs, &agg))).unwrap();
        }
        "delete" => db::patch(p, id, None).unwrap(),
        _ => panic!(),
    }
    println!("ok");
}
