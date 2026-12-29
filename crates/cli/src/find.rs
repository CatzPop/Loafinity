//! From what a person types to what the engine wants: ids, pictures, answers.

use anyhow::{Context, Result, anyhow, bail, ensure};
use loaf_core::{command::*, event::*, ids::*, plugin::{Env, ImageData}};
use std::path::{Path, PathBuf};

/// Short enough to type. The end, because ids made at the same time begin the same.
pub fn short(id: impl ToString) -> String { let s = id.to_string(); s[s.len() - 8..].into() }

/// A whole id, or its end if only one fits.
fn by_id<T: Copy + ToString + std::str::FromStr>(what: &str, typed: &str, all: impl Iterator<Item = T>) -> Result<T> {
    if let Ok(id) = typed.parse() { return Ok(id); }
    let end = typed.to_lowercase();
    let fits: Vec<T> = all.filter(|id| end.len() >= 4 && id.to_string().ends_with(&end)).collect();
    match fits[..] {
        [one] => Ok(one),
        [] => bail!("there is no {what} {typed:?}"),
        _ => bail!("{} {what}s end in {typed:?}; type more of the id", fits.len()),
    }
}

pub fn chat(p: &Picture, typed: &str) -> Result<ChatId> { by_id("chat", typed, p.chats.iter().map(|c| c.id)) }

pub fn chat_line(p: &Picture, id: ChatId) -> Result<&ChatLine> { p.chats.iter().find(|c| c.id == id).ok_or_else(|| Problem::NotThere { what: "chat".into() }.into()) }

/// By folder, name or id. Nothing typed: the project of the current folder.
pub fn project(p: &Picture, typed: Option<&str>) -> Result<ProjectId> {
    let folder = absolute(Path::new(typed.unwrap_or(".")))?;
    if let Some(found) = p.projects.iter().find(|x| same_path(&x.folder, &folder)) { return Ok(found.id); }
    let Some(typed) = typed else { bail!("{} is not a project yet; name one with --project", folder.display()) };
    one_named("project", typed, p.projects.iter().map(|x| (x.id, x.name.as_str())))
}

/// By name or id. Names count only within the project, if one is given.
pub fn area(p: &Picture, project: Option<ProjectId>, typed: &str) -> Result<AreaId> {
    one_named("area", typed, p.areas.iter().filter(|a| project.is_none_or(|x| a.project == x)).map(|a| (a.id, a.name.as_str())))
}

fn one_named<'a, T: Copy + ToString + std::str::FromStr>(what: &str, typed: &str, all: impl Iterator<Item = (T, &'a str)> + Clone) -> Result<T> {
    let named: Vec<T> = all.clone().filter(|(_, name)| name.to_lowercase() == typed.to_lowercase()).map(|(id, _)| id).collect();
    match named[..] {
        [one] => Ok(one),
        [] => by_id(what, typed, all.map(|(id, _)| id)),
        _ => bail!("{} {what}s are called {typed:?}; use the id", named.len()),
    }
}

/// The engine runs in another folder, so it gets whole paths.
pub fn absolute(p: &Path) -> Result<PathBuf> { std::path::absolute(p).with_context(|| format!("not a path: {:?}", p.display().to_string())) }

/// An agent as it was typed: a name, and a program with its arguments.
pub fn new_agent(name: String, talk: Talk, env: &[String], command: Vec<String>) -> Result<AgentSetup> {
    let id = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-").to_lowercase();
    ensure!(!id.is_empty(), "the name needs a letter or a number");
    let env = env.iter().map(|e| e.split_once('=').filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.into(), v.into())).with_context(|| "--env wants NAME=VALUE")).collect::<Result<_>>()?;
    let mut args = command.into_iter();
    let program = PathBuf::from(args.next().context("the start command is missing")?);
    // A bare name is looked up in the search path, by whoever starts it.
    let program = if program.components().count() == 1 && !program.has_root() { program } else { absolute(&program)? };
    Ok(AgentSetup { id: id.into(), name, talk, program, args: args.collect(), env: Env(env) })
}

/// Those of the public list with this in their name or id. A whole one goes before all that only have it in them.
pub fn public(all: Vec<PublicAgent>, typed: &str) -> Vec<PublicAgent> {
    let typed = typed.to_lowercase();
    let names = |a: &PublicAgent| [a.id.to_lowercase(), a.name.to_lowercase()];
    let (whole, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| names(a).contains(&typed));
    if whole.is_empty() { rest.into_iter().filter(|a| names(a).iter().any(|n| n.contains(&typed))).collect() } else { whole }
}

/// By the rules of `folder_key` in `crates/store/src/write.rs`: else a folder would be one project here and two in the history.
pub fn same_path(a: &Path, b: &Path) -> bool { key(a) == key(b) }

#[cfg(windows)]
fn key(p: &Path) -> String { p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase() }
/// Capitals count, and `\` is a letter like any other.
#[cfg(all(unix, not(target_os = "macos")))]
fn key(p: &Path) -> PathBuf { p.components().collect() }
/// As the disk has it, and as given when it isn't there.
#[cfg(target_os = "macos")]
fn key(p: &Path) -> PathBuf { std::fs::canonicalize(p).unwrap_or_else(|_| p.components().collect()) }

/// Reads a picture. What kind it is follows from its first bytes, not its name.
pub fn picture(path: &Path) -> Result<ImageData> {
    let bytes = std::fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    let mime = match &bytes[..] {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => bail!("{} is not a PNG, JPEG, GIF or WebP picture", path.display()),
    };
    ensure!(bytes.len().div_ceil(3) * 4 + 1000 < loaf_pipe::MAX_LINE, "{} is too big to send", path.display());
    Ok(ImageData { mime: mime.into(), base64: base64(&bytes) })
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - three.len()));
        for i in 0..4 { out.push(if i <= three.len() { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }); }
    }
    out
}

/// The id as it is typed in a shell: quotes inside it get lost there.
pub fn typed_ask(id: &AskId) -> String { id.0.replace('"', "") }

/// The open question with this whole id.
pub fn ask<'a>(asks: &'a [Ask], typed: &str) -> Option<&'a Ask> {
    let without: Vec<&Ask> = asks.iter().filter(|a| typed_ask(&a.id) == typed).collect();
    asks.iter().find(|a| a.id.0 == typed && without.len() < 2).or(if let [one] = without[..] { Some(one) } else { None })
}

/// What the user wants to say to a question or request.
pub enum Say { Kind(ChoiceKind), Choice(String), Questions { picks: Vec<String>, texts: Vec<String>, /** Some may stay open. */ partly: bool } }

pub fn answer(ask: &Ask, say: Say, reason: Option<String>) -> Result<Answer> {
    match (&ask.what, say) {
        (AskWhat::Approval { options, deny_with_reason }, say @ (Say::Kind(_) | Say::Choice(_))) => {
            let fits: Vec<&Choice> = options.iter().filter(|o| match &say { Say::Kind(k) => o.what == *k, Say::Choice(id) => o.id == *id, _ => false }).collect();
            let offered = || options.iter().map(|o| format!("{:?} ({})", o.id, o.label)).collect::<Vec<_>>().join(", ");
            let choice = match fits[..] {
                [one] => one,
                [] => bail!("the agent doesn't offer that; pick one with --choice: {}", offered()),
                _ => bail!("the agent offers several of that kind; pick one with --choice: {}", offered()),
            };
            ensure!(reason.is_none() || *deny_with_reason && matches!(choice.what, ChoiceKind::DenyOnce | ChoiceKind::DenyAlways), "the agent takes no reason with this answer");
            Ok(Answer::Choice { id: choice.id.clone(), reason })
        }
        (AskWhat::Questions { questions }, Say::Questions { picks, texts, partly }) => {
            ensure!(reason.is_none(), "a question takes no reason; say it with --text, if the agent allows that");
            let mut answers: Vec<QuestionAnswer> = questions.iter().map(|q| QuestionAnswer { question: q.id.clone(), options: vec![], text: None }).collect();
            for typed in &picks {
                let (i, wanted) = which(questions, typed)?;
                let q = &questions[i];
                let o = q.options.iter().find(|o| o.id == wanted).or_else(|| q.options.iter().find(|o| o.label.to_lowercase() == wanted.to_lowercase()));
                let o = o.ok_or_else(|| anyhow!("{wanted:?} is not an answer to {:?}; there are: {}", q.text, q.options.iter().map(|o| format!("{:?}", o.label)).collect::<Vec<_>>().join(", ")))?;
                if !answers[i].options.contains(&o.id) { answers[i].options.push(o.id.clone()); }
                ensure!(q.several || answers[i].options.len() == 1, "only one answer fits {:?}", q.text);
            }
            for typed in &texts {
                let (i, text) = which(questions, typed)?;
                ensure!(questions[i].own_text, "{:?} takes no text of your own", questions[i].text);
                ensure!(answers[i].text.replace(text.into()).is_none(), "two texts for {:?}", questions[i].text);
            }
            let open = |a: &QuestionAnswer| a.options.is_empty() && a.text.is_none();
            ensure!(!answers.iter().all(open), "no answer in it; close the question with --skip");
            if let Some(i) = answers.iter().position(open).filter(|_| !partly) { bail!("no answer yet to {:?} (--partly leaves it open)", questions[i].text); }
            // Where several may fit, "none" is an answer too.
            let mut several = questions.iter().map(|q| q.several);
            answers.retain(|a| several.next().unwrap_or(false) || !open(a));
            Ok(Answer::Questions { answers })
        }
        (AskWhat::Approval { .. }, _) => bail!("this is a request for approval: answer with --allow, --always, --deny or --choice"),
        (AskWhat::Questions { .. }, _) => bail!("this is a question: answer with --pick, --text or --skip"),
    }
}

/// With one question, all of it is the answer. With several, `2=red` or `<id>=red` says for which. The number is what the user
/// sees, so it goes before an id that happens to be a number.
fn which<'a>(questions: &[Question], typed: &'a str) -> Result<(usize, &'a str)> {
    if questions.len() == 1 { return Ok((0, typed)); }
    let after = |name: &str| typed.strip_prefix(name).and_then(|rest| rest.strip_prefix('='));
    let by_number = (0..questions.len()).find_map(|i| Some((i, after(&(i + 1).to_string())?)));
    by_number.or_else(|| questions.iter().enumerate().find_map(|(i, q)| Some((i, after(&q.id)?))))
        .ok_or_else(|| anyhow!("there are {} questions: say which one, like 2={typed}", questions.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_usual_one() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] { assert_eq!(base64(plain.as_bytes()), coded); }
        assert_eq!(base64(&[0xff, 0xff, 0xfe]), "///+");
    }

    fn approval(options: &[(&str, ChoiceKind)], deny_with_reason: bool) -> Ask {
        let options = options.iter().map(|&(id, what)| Choice { id: id.into(), what, label: id.to_uppercase() }).collect();
        Ask { id: "a".into(), tool: None, title: "Run".into(), details: String::new(), what: AskWhat::Approval { options, deny_with_reason } }
    }

    #[test]
    fn approvals() {
        use ChoiceKind::*;
        let a = approval(&[("y", AllowOnce), ("p1", AllowAlways), ("p2", AllowAlways), ("n", DenyOnce)], true);
        let chosen = |id: &str, reason: Option<&str>| Answer::Choice { id: id.into(), reason: reason.map(Into::into) };
        assert_eq!(answer(&a, Say::Kind(AllowOnce), None).unwrap(), chosen("y", None));
        assert_eq!(answer(&a, Say::Kind(DenyOnce), Some("no".into())).unwrap(), chosen("n", Some("no")));
        assert_eq!(answer(&a, Say::Choice("p2".into()), None).unwrap(), chosen("p2", None));
        assert!(answer(&a, Say::Kind(AllowAlways), None).unwrap_err().to_string().contains("\"p2\" (P2)"));
        assert!(answer(&a, Say::Kind(AllowOnce), Some("why".into())).is_err());
        assert!(answer(&a, Say::Questions { picks: vec!["y".into()], texts: vec![], partly: false }, None).is_err());
        // A plain "no" never becomes "never again".
        assert!(answer(&approval(&[("y", AllowOnce), ("never", DenyAlways)], false), Say::Kind(DenyOnce), None).is_err());
        assert!(answer(&approval(&[("n", DenyOnce)], false), Say::Kind(DenyOnce), Some("why".into())).is_err());
    }

    #[test]
    fn questions() {
        let q = |id: &str, several, own_text| Question { id: id.into(), text: format!("{id}?"), options: ["Red", "a=b"].map(|l| QuestionOption { id: format!("{id}-{l}"), label: l.into(), about: String::new() }).to_vec(), several, own_text };
        let ask = |questions| Ask { id: "a".into(), tool: None, title: "Q".into(), details: String::new(), what: AskWhat::Questions { questions } };
        let say = |a: &Ask, picks: &[&str], texts: &[&str]| answer(a, Say::Questions { picks: picks.iter().map(|s| s.to_string()).collect(), texts: texts.iter().map(|s| s.to_string()).collect(), partly: false }, None);
        let got = |question: &str, options: &[&str], text: Option<&str>| QuestionAnswer { question: question.into(), options: options.iter().map(|s| s.to_string()).collect(), text: text.map(Into::into) };
        let one = ask(vec![q("c", false, false)]);
        assert_eq!(say(&one, &["a=b"], &[]).unwrap(), Answer::Questions { answers: vec![got("c", &["c-a=b"], None)] });
        assert!(say(&one, &["red", "a=b"], &[]).is_err());
        assert!(say(&one, &["blue"], &[]).is_err());
        assert!(say(&one, &[], &["x"]).is_err());
        assert!(answer(&one, Say::Questions { picks: vec!["red".into()], texts: vec![], partly: false }, Some("but".into())).is_err(), "a reason would get lost");
        assert!(say(&one, &[], &[]).is_err());
        let two = ask(vec![q("c", true, false), q("d", false, true)]);
        assert_eq!(say(&two, &["1=red", "c=a=b"], &["2=my own"]).unwrap(), Answer::Questions { answers: vec![got("c", &["c-Red", "c-a=b"], None), got("d", &[], Some("my own"))] });
        assert!(say(&two, &["red"], &[]).is_err());
        assert!(say(&two, &["1=red"], &[]).unwrap_err().to_string().contains("d?"));
        // Left open on purpose. "None of these" is an answer where several may fit.
        let partly = |picks: &[&str], texts: &[&str]| answer(&two, Say::Questions { picks: picks.iter().map(|s| s.to_string()).collect(), texts: texts.iter().map(|s| s.to_string()).collect(), partly: true }, None).unwrap();
        assert_eq!(partly(&["1=red"], &[]), Answer::Questions { answers: vec![got("c", &["c-Red"], None)] });
        assert_eq!(partly(&[], &["2=x"]), Answer::Questions { answers: vec![got("c", &[], None), got("d", &[], Some("x"))] });
        // The number on the screen counts, also when the agent's own ids are numbers.
        let numbered = ask(vec![q("0", false, false), q("1", false, false)]);
        assert_eq!(say(&numbered, &["1=red", "2=a=b"], &[]).unwrap(), Answer::Questions { answers: vec![got("0", &["0-Red"], None), got("1", &["1-a=b"], None)] });
    }

    #[test]
    fn a_folder_is_the_same_as_in_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("Work");
        std::fs::create_dir(&work).unwrap();
        let same = |p: PathBuf| same_path(&work, &p);
        assert!(same(dir.path().join("Work/")) && same(dir.path().join("./Work")) == !cfg!(windows) && !same(dir.path().join("other")));
        // Up to the system, and on a Mac to the disk.
        let lower = dir.path().join("work");
        assert_eq!(same(lower.clone()), if cfg!(target_os = "macos") { lower.exists() } else { cfg!(windows) });
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&work, &link).unwrap();
            assert_eq!(same(link), cfg!(target_os = "macos"));
            assert!(!same_path(Path::new("/no/a\\b"), Path::new("/no/a/b")) && same_path(Path::new("/no//a/"), Path::new("/no/a")));
        }
    }

    #[test]
    fn ids_by_their_end() {
        let ids: Vec<ChatId> = ["0190aaaa-0000-7000-8000-00000000abcd", "0190aaaa-0000-7000-8000-00000001abcd"].map(|s| s.parse().unwrap()).to_vec();
        let find = |t: &str| by_id("chat", t, ids.iter().copied());
        assert_eq!(find("1ABCD").unwrap(), ids[1]);
        assert_eq!(find(&ids[0].to_string()).unwrap(), ids[0]);
        assert!(find("abcd").unwrap_err().to_string().contains("2 chats"));
        assert!(find("bcd").is_err());
        assert!(find("").is_err());
    }
}
