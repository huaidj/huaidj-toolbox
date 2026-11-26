use huaidj_library_inventory as inv;
fn args(a:&[&str])->Vec<String>{a.iter().map(|s|s.to_string()).collect()}
#[test]fn no_io_capabilities_and_error_namespace(){let(code,v)=inv::cli(&args(&["capabilities","--json"]));assert_eq!(code,0);assert_eq!(v["can_write"],false);assert_eq!(v["max_objects"],10000);for a in [vec![],vec!["unknown"],vec!["snapshot","C:\\DOES_NOT_EXIST\\x","bad","unknown_kind"],vec!["m2","relative","hash","relative","hash"]]{let(code,v)=inv::cli(&args(&a));assert_eq!(code,2);assert_eq!(v["can_write"],false);assert_ne!(v["schema"],"mixtape.recover-result.v1");}}
#[test]fn exact_capability_arguments_only(){for a in [vec!["capabilities"],vec!["capabilities","--json","extra"]]{assert_eq!(inv::cli(&args(&a)).0,2);}}
