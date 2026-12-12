//! A one-page account of a session, as a web page saved on this computer:
//! what changed in the tune, what the log's health check found, what the
//! review said, and which warnings are on. Nothing is sent anywhere.

use crate::{health::Level, limits::State};

/// One table or setting with staged changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub name: String,
    pub unit: String,
    /// Where each changed cell is, what it was, and what it is now.
    pub cells: Vec<(String, String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogPart {
    pub name: String,
    pub length: String,
    /// The health check: how each line is marked, the line, and how it was judged.
    pub health: Vec<(Level, String, String)>,
    /// Each pull found: when, and its line.
    pub pulls: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewPart {
    pub table: String,
    pub against: String,
    pub used: usize,
    pub total: usize,
    pub would_change: usize,
    /// The smallest and largest change, as shown on the Review screen.
    pub range: Option<(String, String)>,
    /// Cells with enough readings, and cells in the table.
    pub covered: (usize, usize),
    pub rough: usize,
    /// Why readings were left out, with how many.
    pub left_out: Vec<(String, usize)>,
}

/// Everything a report says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    pub when: String,
    /// The tune's file name and its ECU.
    pub tune: Option<(String, String)>,
    pub changes: Vec<Changed>,
    /// What the tuner wrote about the changes staged now.
    pub note: String,
    pub log: Option<LogPart>,
    pub review: Option<ReviewPart>,
    /// Saved versions of this tune, newest first: when, how many cells,
    /// what was changed, and the tuner's note.
    pub versions: Vec<(String, usize, String, String)>,
    /// Each warning or protection: its name, whether it is on, and its settings.
    pub warnings: Vec<(String, State, String)>,
}

/// Most changed cells listed for one table.
const LISTED: usize = 60;

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The report as a web page that stands on its own: no pictures, scripts
/// or links to anywhere.
pub fn html(report: &Report) -> String {
    let mut page = String::from(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>unitune session report</title>\n<style>\nbody{font:15px/1.45 system-ui,Segoe UI,sans-serif;color:#1c2330;max-width:60rem;margin:2rem auto;padding:0 1rem}\nh1{font-size:1.5rem;margin:0 0 .2rem}h2{font-size:1.1rem;margin:1.8rem 0 .5rem;border-bottom:1px solid #cfd6e0;padding-bottom:.2rem}h3{font-size:1rem;margin:1rem 0 .3rem}\np{margin:.3rem 0}.quiet{color:#5c6675}\ntable{border-collapse:collapse;margin:.3rem 0}td,th{border:1px solid #cfd6e0;padding:.15rem .6rem;text-align:left}th{background:#eef2f7}td.n{text-align:right;font-variant-numeric:tabular-nums}\nul{margin:.3rem 0;padding-left:1.2rem}li{margin:.15rem 0}\n.bad{color:#b3261e;font-weight:600}.look{color:#9a5b00;font-weight:600}.fine{color:#1f7a3d}.off{color:#9a5b00;font-weight:600}.on{color:#1f7a3d}\n@media print{body{margin:0}}\n</style>\n</head>\n<body>\n",
    );
    page.push_str("<h1>unitune session report</h1>\n");
    let tune = match &report.tune {
        Some((name, ecu)) => format!("{} ({})", escaped(name), escaped(ecu)),
        None => "No tune open".to_owned(),
    };
    page.push_str(&format!(
        "<p class=\"quiet\">{}. {tune}.</p>\n",
        escaped(&report.when)
    ));

    page.push_str("<h2>What changed in the tune</h2>\n");
    if !report.note.is_empty() {
        page.push_str(&format!("<p>Note: {}</p>\n", escaped(&report.note)));
    }
    if report.changes.is_empty() {
        page.push_str("<p>Nothing is staged. The tune is as it was opened.</p>\n");
    }
    for changed in &report.changes {
        let unit = if changed.unit.is_empty() {
            String::new()
        } else {
            format!(" [{}]", escaped(&changed.unit))
        };
        page.push_str(&format!(
            "<h3>{}{unit}: {} changed</h3>\n<table><tr><th>Where</th><th>Was</th><th>Now</th></tr>\n",
            escaped(&changed.name),
            match changed.cells.len() {
                1 => "1 value".to_owned(),
                count => format!("{count} values"),
            }
        ));
        for (place, was, now) in changed.cells.iter().take(LISTED) {
            page.push_str(&format!(
                "<tr><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td></tr>\n",
                escaped(place),
                escaped(was),
                escaped(now)
            ));
        }
        page.push_str("</table>\n");
        if changed.cells.len() > LISTED {
            page.push_str(&format!(
                "<p class=\"quiet\">And {} more.</p>\n",
                changed.cells.len() - LISTED
            ));
        }
    }

    if let Some(review) = &report.review {
        page.push_str("<h2>Review</h2>\n");
        page.push_str(&format!(
            "<p>{} against {}: {} of {} readings used. {} cells would change{}.</p>\n",
            escaped(&review.table),
            escaped(&review.against),
            review.used,
            review.total,
            review.would_change,
            match &review.range {
                Some((low, high)) => format!(", from {} to {}", escaped(low), escaped(high)),
                None => String::new(),
            }
        ));
        page.push_str(&format!(
            "<p>{} of {} cells have enough readings. {} changed cells would stick out from the cells around them.</p>\n",
            review.covered.0, review.covered.1, review.rough
        ));
        if !review.left_out.is_empty() {
            page.push_str("<p class=\"quiet\">Readings left out: ");
            let each: Vec<String> = review
                .left_out
                .iter()
                .map(|(why, count)| format!("{} ({count})", escaped(&why.to_lowercase())))
                .collect();
            page.push_str(&each.join(", "));
            page.push_str(".</p>\n");
        }
    }

    if let Some(log) = &report.log {
        page.push_str(&format!(
            "<h2>Log: {}</h2>\n<p class=\"quiet\">{} recorded.</p>\n",
            escaped(&log.name),
            escaped(&log.length)
        ));
        if !log.health.is_empty() {
            page.push_str("<h3>Health check</h3>\n<ul>\n");
            for (level, line, judged) in &log.health {
                let (class, mark) = match level {
                    Level::Bad => ("bad", "Red"),
                    Level::Look => ("look", "Look"),
                    Level::Fine => ("fine", "Fine"),
                };
                page.push_str(&format!(
                    "<li><span class=\"{class}\">{mark}.</span> {}{}</li>\n",
                    escaped(line),
                    if judged.is_empty() {
                        String::new()
                    } else {
                        format!(" <span class=\"quiet\">{}</span>", escaped(judged))
                    }
                ));
            }
            page.push_str("</ul>\n");
        }
        page.push_str("<h3>Pulls</h3>\n");
        if log.pulls.is_empty() {
            page.push_str("<p>None found in this log.</p>\n");
        } else {
            page.push_str("<ul>\n");
            for (when, line) in &log.pulls {
                page.push_str(&format!("<li>{}: {}</li>\n", escaped(when), escaped(line)));
            }
            page.push_str("</ul>\n");
        }
    }

    if !report.versions.is_empty() {
        page.push_str("<h2>Saved versions of this tune</h2>\n<table><tr><th>Saved</th><th>Note</th><th>Cells</th><th>What was changed</th></tr>\n");
        for (when, cells, changed, note) in &report.versions {
            page.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td class=\"n\">{cells}</td><td>{}</td></tr>\n",
                escaped(when),
                escaped(note),
                escaped(changed)
            ));
        }
        page.push_str("</table>\n");
    }

    if !report.warnings.is_empty() {
        page.push_str("<h2>Warnings and protections in the tune</h2>\n<table><tr><th></th><th>Warning</th><th>Settings</th></tr>\n");
        for (title, state, settings) in &report.warnings {
            let (class, words) = match state {
                State::On => ("on", "On"),
                State::Off => ("off", "Off"),
                State::Unknown => ("quiet", ""),
            };
            page.push_str(&format!(
                "<tr><td class=\"{class}\">{words}</td><td>{}</td><td>{}</td></tr>\n",
                escaped(title),
                escaped(settings)
            ));
        }
        page.push_str("</table>\n<p class=\"quiet\">Found by what each setting is called, with the staged changes counted.</p>\n");
    }
    page.push_str("<p class=\"quiet\" style=\"margin-top:2rem\">Made by unitune on this computer. Nothing in it was sent anywhere.</p>\n</body>\n</html>\n");
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_one_page_that_stands_on_its_own() {
        let report = Report {
            when: "2026-11-20 2240".into(),
            tune: Some(("sample <v2>.m1cfg".into(), "MoTeC M1".into())),
            changes: vec![Changed {
                name: "Engine.Efficiency.Value".into(),
                unit: "%".into(),
                cells: (0..70)
                    .map(|cell| {
                        (
                            format!("{} rpm, 100 kPa", cell * 100),
                            "90.0".into(),
                            "92.5".into(),
                        )
                    })
                    .collect(),
            }],
            log: Some(LogPart {
                name: "drive.log".into(),
                length: "0:30:28".into(),
                health: vec![(
                    Level::Bad,
                    "Leanest 8 % lean of the aim".into(),
                    "Red over 10 %.".into(),
                )],
                pulls: vec![("0:21:39".into(), "1220 to 3430 rpm in 1.2 s".into())],
            }),
            review: Some(ReviewPart {
                table: "Engine.Efficiency.Value".into(),
                against: "drive.log".into(),
                used: 9857,
                total: 18263,
                would_change: 67,
                range: Some(("-11.3%".into(), "+24.1%".into())),
                covered: (83, 644),
                rough: 19,
                left_out: vec![("Fuel was cut".into(), 1200)],
            }),
            warnings: vec![(
                "Coolant Temperature Warning".into(),
                State::On,
                "Maximum 95.0 C".into(),
            )],
            note: "leaned the <3,000 rpm> row".into(),
            versions: vec![(
                "2026-11-13 0554".into(),
                28,
                "Engine Efficiency Value".into(),
                "warm-up points added".into(),
            )],
        };
        let page = html(&report);
        assert!(page.starts_with("<!doctype html>") && page.ends_with("</html>\n"));
        // A file name cannot break the page.
        assert!(page.contains("sample &lt;v2&gt;.m1cfg (MoTeC M1)"));
        assert!(page.contains("Engine.Efficiency.Value [%]: 70 values changed"));
        assert_eq!(
            page.matches("<td class=\"n\">").count(),
            LISTED * 2 + 1,
            "the long list is cut; one more is the saved version's cell count"
        );
        assert!(page.contains("<p>Note: leaned the &lt;3,000 rpm&gt; row</p>"));
        assert!(page.contains(
            "<td>2026-11-13 0554</td><td>warm-up points added</td><td class=\"n\">28</td>"
        ));
        assert!(page.contains("And 10 more."));
        assert!(page.contains(
            "9857 of 18263 readings used. 67 cells would change, from -11.3% to +24.1%."
        ));
        assert!(page.contains("<span class=\"bad\">Red.</span> Leanest 8 % lean of the aim"));
        assert!(page.contains("<li>0:21:39: 1220 to 3430 rpm in 1.2 s</li>"));
        assert!(page.contains("<td class=\"on\">On</td><td>Coolant Temperature Warning</td>"));
        // Nothing fetched from anywhere.
        assert!(!page.contains("http") && !page.contains("<script") && !page.contains("<img"));

        let bare = html(&Report::default());
        assert!(bare.contains("No tune open"));
        assert!(bare.contains("Nothing is staged."));
        assert!(!bare.contains("<h2>Review") && !bare.contains("<h2>Log"));
    }
}
