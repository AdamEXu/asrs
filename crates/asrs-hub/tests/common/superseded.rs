use asrs_parity::vectors::Superseded;

const NO_COLOR: &str = "TypeError: Cannot read properties of undefined (reading 'startsWith')";

const TABS_AFTER_ODOMETRY: &str = concat!(
    r##",{"o":[["type",{"n":"4018000000000000"}],["title",""],["controller",{"o":[["sources",[{"o":[["type","independent"],["logKey","/Drive/Velocity"],["logType","Number"],["visible",true],["options",{"o":[["color","#2b66a2"]]}]]}]],["timeRange","full"],["rangeMin",{"n":"0000000000000000"}],["rangeMax",{"n":"4024000000000000"}],["stepSize",{"n":"3ff0000000000000"}]]}],["controllerUUID","stats"],["renderer",null],["controlsHeight",{"n":"4069000000000000"}]]}"##,
    r#",{"o":[["type",{"n":"401c000000000000"}],["title",""],["controller",null],["controllerUUID","video"],["renderer",null],["controlsHeight",{"n":"4055400000000000"}]]}"#,
    r#",{"o":[["type",{"n":"4020000000000000"}],["title",""],["controller",["None","None","None","None","None","None"]],["controllerUUID","joy"],["renderer",null],["controlsHeight",{"n":"4055400000000000"}]]}"#,
    r#",{"o":[["type",{"n":"4026000000000000"}],["title",""],["controller",{"o":[["sources",[{"o":[["type","plus"],["logKey","/Vision/Points"],["logType","NumberArray"],["visible",true],["options",{"o":[["size","medium"],["groupSize","1"]]}]]}]],["width",{"n":"4084000000000000"}],["height",{"n":"407e000000000000"}],["orientation",""],["origin",""]]}],["controllerUUID","points"],["renderer",null],["controlsHeight",{"n":"4069000000000000"}]]}"#,
    r#",{"o":[["type",{"n":"4028000000000000"}],["title",""],["controller",null],["controllerUUID","meta"],["renderer",null],["controlsHeight",{"n":"0000000000000000"}]]}"#,
);

/// What AdvantageScope 771f298d (#471), ported ahead of the pin, changes in hub vector `id`: a
/// source without its type's colour option no longer stops the restore. `v4.1.6-others` restores
/// its other tabs, and `v4.1.6-odometry-legacy` goes on to its next source, whose type is unknown.
/// Delete this once the vector is recorded from an upstream that has the fix.
pub fn by_771f298d(id: &str) -> Vec<Superseded> {
    if id != "hub/lifecycle-restored-older-layouts" {
        return Vec::new();
    }
    let no_color = |kind: &str| format!(r#"{{"exception":"{kind}","error":"{NO_COLOR}"}}"#);
    let last_tab = r#"["isFTC",false]]}],["controlsHeight",{"n":"4069000000000000"}]]}"#;
    let robot = r#"["logKey","/Odometry/Robot"],["logType","Pose2d"],["visible",true],["options",{"o":[]}]]}"#;
    let legacy = r#",{"o":[["type","robotLegacy"],["logKey","/Odometry/Old"],["logType","NumberArray"],["visible",true],["options",{"o":[["format","Pose2d"],["units","radians"]]}]]}"#;
    vec![
        Superseded::new(12, no_color("unhandledRejection"), ""),
        Superseded::new(13, no_color("requestAnimationFrame"), ""),
        Superseded::new(
            15,
            r#"["selected",{"n":"3ff0000000000000"}]"#,
            r#"["selected",{"n":"4000000000000000"}]"#,
        ),
        Superseded::new(15, last_tab, format!("{last_tab}{TABS_AFTER_ODOMETRY}")),
        Superseded::new(17, NO_COLOR, "undefined: undefined"),
        Superseded::new(18, NO_COLOR, r#"Unknown type \"robotLegacy\""#),
        Superseded::new(20, robot, format!("{robot}{legacy}")),
    ]
}
