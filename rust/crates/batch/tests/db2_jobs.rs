//! The DB2 module's jobs: MNTTRDB2 (COBTUPDT), TRANEXTR (DSNTIAUL unloads) feeding TRANTYPE/TRANCATG, CREADB21.
use batch::jobs::{run_job, Env, JobOpts};

#[test]
fn maintain_extract_and_reload_transaction_types() {
    let root = std::env::temp_dir().join(format!("carddemo-test-db2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("datasets")).unwrap();
    let v = vsam::Vsam::open(root.join("carddemo.db")).unwrap();
    let seed = batch::repro::sample_seed_dir();
    batch::repro::reset(&v, &seed).unwrap();
    let env = Env { vsam: &v, root: root.clone(), seed, echo: false };
    let o = JobOpts::default();

    // without its input data set the step is not run (allocation fails, as on the mainframe)
    let (_, a) = run_job(&env, "MNTTRDB2", &o).unwrap_err();
    assert_eq!(a, batch::Abend(9));

    let recs = ["A08NEW TYPE", "U02Payment", "X99BAD"];
    let data: Vec<u8> = recs.iter().flat_map(|r| format!("{r:<53}").into_bytes()).collect();
    std::fs::write(root.join("datasets/INPFILE"), data).unwrap();
    let logs = run_job(&env, "MNTTRDB2", &o).unwrap();
    // the invalid type after the last SQL statement leaves RETURN-CODE 4
    assert_eq!(logs[0].rc, Ok(4));
    assert!(logs[0].sysout.iter().any(|l| l.trim_end() == "ERROR: TYPE NOT VALID"), "{:?}", logs[0].sysout);

    run_job(&env, "TRANEXTR", &o).unwrap();
    let ext = std::fs::read(env.ds("TRANTYPE.PS")).unwrap();
    assert_eq!(ext.len(), 8 * 60);
    assert_eq!(&ext[60..120], format!("02{:<50}00000000", "Payment").as_bytes());
    assert_eq!(&ext[420..480], format!("08{:<50}00000000", "NEW TYPE").as_bytes());
    assert_eq!(std::fs::read(env.ds("TRANCATG.PS")).unwrap().len(), 18 * 60);
    // the previous extracts (the shipped files) were backed up first
    assert_eq!(std::fs::read(env.gdg("TRANTYPE.BKUP", 0)).unwrap().len(), 7 * 60);

    // TRANTYPE now loads the extract into the VSAM file the transaction report reads
    run_job(&env, "TRANTYPE", &o).unwrap();
    assert_eq!(v.count("TRANTYPE").unwrap(), 8);
    assert_eq!(&v.read("TRANTYPE", b"01").unwrap()[..10], b"01PURCHASE");

    // CREADB21 puts the tables back to the shipped rows
    run_job(&env, "CREADB21", &o).unwrap();
    let types = db2::Db2::new(&v).types(false).unwrap();
    assert_eq!(types.len(), 7);
    assert_eq!(types[1].description, b"PAYMENT");
    std::fs::remove_dir_all(&root).ok();
}
