//! Where a Kotlin step should not stop: in code the user did not write. Kotlin inlines `let`,
//! `map`, `forEach`… into the caller, so their lines are the caller's, numbered past its last line
//! and mapped back to the library file by the class's SMAP (`SourceDebugExtension`). Synthetic
//! `$default` and `access$` methods are bridges to the real one. A step into the Kotlin or Java
//! runtime steps out again: JDWP class filters can't be used for that, the JVM loses a filtered
//! step in the hidden frames that allocate a lambda.

use super::{LinkInspector, bytecode, wire};
use crate::ids::ReplyIds;
use ide_jvm_inspect::InspectError;

/// Bridges a step passes through: `ACC_BRIDGE`.
const BRIDGE: i32 = 0x0040;

/// Source paths (as the SMAP names them) of the libraries whose inlined code is stepped over.
const LIBRARIES: &[&str] = &["kotlin/", "kotlinx/", "java/", "javax/"];

/// Packages of the runtimes a step doesn't stop in.
const RUNTIME: &[&str] = &["kotlin.", "kotlinx.", "java.", "javax.", "jdk.", "sun.", "com.sun."];

/// Why the top frame of a thread is not where a step should stop: the library file its inlined
/// line comes from, the bridge method, or the runtime class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiddenStep {
    Inlined(String),
    Bridge(String),
    Runtime(String),
}

/// A JDWP step depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepDepth {
    Into,
    Over,
    Out,
}

impl StepDepth {
    pub fn jdwp(self) -> i32 {
        match self {
            StepDepth::Into => 0,
            StepDepth::Over => 1,
            StepDepth::Out => 2,
        }
    }
}

/// The steps that carry one the user asked for through hidden code.
#[derive(Debug, Clone)]
pub struct StepThrough {
    asked: StepDepth,
    stepped_out: bool,
    steps: u32,
}

impl StepThrough {
    /// Hidden stops a step goes through before it stops where it is.
    const LIMIT: u32 = 64;

    pub fn new(asked: StepDepth) -> Self {
        StepThrough { asked, stepped_out: false, steps: 0 }
    }

    /// The next step after a stop that is `hidden` (`None`: the user's code); `None` stops there.
    pub fn next(&mut self, hidden: Option<&HiddenStep>) -> Option<StepDepth> {
        self.steps += 1;
        if self.steps > Self::LIMIT {
            return None;
        }
        let into = self.asked == StepDepth::Into;
        match hidden {
            // Out of the runtime, Step Into goes on to the next call or line.
            None if self.stepped_out && into => {
                self.stepped_out = false;
                Some(StepDepth::Into)
            }
            None => None,
            Some(HiddenStep::Inlined(_)) if self.asked == StepDepth::Out => Some(StepDepth::Over),
            Some(HiddenStep::Inlined(_)) => Some(self.asked),
            Some(HiddenStep::Bridge(_)) => Some(if into { StepDepth::Into } else { StepDepth::Out }),
            Some(HiddenStep::Runtime(_)) => {
                self.stepped_out = true;
                Some(StepDepth::Out)
            }
        }
    }
}

/// The file a line of the class's output maps to in the `Kotlin` stratum of `smap`, `None` when
/// the line is the class's own (or the SMAP does not cover it).
pub fn smap_source(smap: &str, line: u32) -> Option<String> {
    let mut files: Vec<(u32, String)> = Vec::new();
    let mut section = "";
    let mut stratum = "";
    let mut lines = smap.lines().peekable();
    let mut own = None;
    while let Some(text) = lines.next() {
        let text = text.trim_end();
        if let Some(rest) = text.strip_prefix("*S ") {
            stratum = rest.trim();
            section = "";
            continue;
        }
        if text.starts_with('*') {
            section = text;
            if text == "*E" {
                break;
            }
            continue;
        }
        if stratum != "Kotlin" {
            continue;
        }
        match section {
            "*F" => {
                // `+ id name` then the path, or `id name`.
                let (with_path, entry) = match text.strip_prefix("+ ") {
                    Some(entry) => (true, entry),
                    None => (false, text),
                };
                let Some((id, name)) = entry.split_once(' ') else { continue };
                let Ok(id) = id.trim().parse::<u32>() else { continue };
                let path = if with_path { lines.next().map(|p| p.trim().to_owned()) } else { None };
                own.get_or_insert(id);
                files.push((id, path.unwrap_or_else(|| name.trim().to_owned())));
            }
            "*L" => {
                // InputStart[#FileId][,Repeat]:OutputStart[,Increment]
                let Some((input, output)) = text.split_once(':') else { continue };
                let (input, repeat) = input.split_once(',').unwrap_or((input, "1"));
                let file = input.split_once('#').map_or(Some(own.unwrap_or(1)), |(_, id)| id.parse().ok());
                let (start, increment) = output.split_once(',').unwrap_or((output, "1"));
                let (Some(file), Ok(repeat), Ok(start), Ok(increment)) =
                    (file, repeat.parse::<u32>(), start.parse::<u32>(), increment.parse::<u32>())
                else {
                    continue;
                };
                let end = start + repeat * increment.max(1);
                if (start..end).contains(&line) && Some(file) != own {
                    return files.iter().find(|(id, _)| *id == file).map(|(_, path)| path.clone());
                }
            }
            _ => {}
        }
    }
    None
}

fn is_runtime(class_name: &str) -> bool {
    RUNTIME.iter().any(|p| class_name.starts_with(p)) || class_name.contains("$$Lambda")
}

fn is_library(path: &str) -> bool {
    LIBRARIES.iter().any(|lib| path.starts_with(lib))
}

/// `$default` stubs and `access$` accessors: the step goes on into the method they call.
fn is_bridge_name(name: &str) -> bool {
    name.ends_with("$default") || name.starts_with("access$")
}

/// Where a frame stands: its class, method and line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameLine {
    pub class_name: String,
    pub method: String,
    pub line: Option<u32>,
}

impl LinkInspector {
    /// Where frame `depth` (0 = top) of `thread` stands.
    pub async fn frame_line(&self, thread: u64, depth: u32) -> Result<Option<FrameLine>, InspectError> {
        let sizes = self.sizes()?;
        let mut body = wire::id_body(thread, sizes.object);
        body.extend((depth as i32).to_be_bytes());
        body.extend(1i32.to_be_bytes());
        let frames = wire::frames(&self.call(11, 6, body, ReplyIds::None).await?, &sizes)?;
        let Some((_, at)) = frames.first().copied() else { return Ok(None) };
        let methods = wire::methods(
            &self.call(2, 5, wire::id_body(at.class, sizes.reference_type), ReplyIds::None).await?,
            &sizes,
        )?;
        let method = methods.iter().find(|m| m.id == at.method).map(|m| m.name.clone()).unwrap_or_default();
        let body = wire::two_ids_body(at.class, sizes.reference_type, at.method, sizes.method);
        let line = match self.call(6, 1, body, ReplyIds::None).await {
            Ok(reply) => bytecode::line_at(&wire::line_table(&reply)?, at.index),
            Err(_) => None,
        };
        Ok(Some(FrameLine { class_name: self.class_name(at.class).await?, method, line }))
    }

    /// Why a step that stopped at the top frame of `thread` should go on, `None` when it stops in
    /// the user's own code.
    pub async fn hidden_step(&self, thread: u64) -> Result<Option<HiddenStep>, InspectError> {
        let sizes = self.sizes()?;
        let mut body = wire::id_body(thread, sizes.object);
        body.extend(0i32.to_be_bytes());
        body.extend(1i32.to_be_bytes());
        let frames = wire::frames(&self.call(11, 6, body, ReplyIds::None).await?, &sizes)?;
        let Some((_, at)) = frames.first().copied() else { return Ok(None) };
        let class_name = self.class_name(at.class).await?;
        if is_runtime(&class_name) {
            return Ok(Some(HiddenStep::Runtime(class_name)));
        }
        let methods = wire::methods(
            &self.call(2, 5, wire::id_body(at.class, sizes.reference_type), ReplyIds::None).await?,
            &sizes,
        )?;
        if let Some(m) = methods.iter().find(|m| m.id == at.method)
            && (m.modifiers & BRIDGE != 0 || is_bridge_name(&m.name))
        {
            return Ok(Some(HiddenStep::Bridge(m.name.clone())));
        }
        // ABSENT_INFORMATION: no SMAP, nothing inlined.
        let Ok(reply) = self.call(2, 12, wire::id_body(at.class, sizes.reference_type), ReplyIds::None).await else {
            return Ok(None);
        };
        let smap = wire::string(&reply)?;
        let body = wire::two_ids_body(at.class, sizes.reference_type, at.method, sizes.method);
        let Ok(reply) = self.call(6, 1, body, ReplyIds::None).await else { return Ok(None) };
        let Some(line) = bytecode::line_at(&wire::line_table(&reply)?, at.index) else { return Ok(None) };
        Ok(smap_source(&smap, line).filter(|path| is_library(path)).map(HiddenStep::Inlined))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMAP: &str = "SMAP
Steps.kt
Kotlin
*S Kotlin
*F
+ 1 Steps.kt
com/example/orders/StepsKt
+ 2 fake.kt
kotlin/jvm/internal/FakeKt
+ 3 Standard.kt
kotlin/StandardKt__StandardKt
+ 4 Util.kt
com/example/orders/UtilKt
*L
1#1,40:1
1#2:41
13#3:42
14#3,2:43
5#4:45
*E
*S KotlinDebug
*F
+ 1 Steps.kt
com/example/orders/StepsKt
*L
8#1:42
*E
";

    #[test]
    fn inlined_lines_map_to_their_library() {
        assert_eq!(smap_source(SMAP, 7), None, "the class's own line");
        assert_eq!(smap_source(SMAP, 40), None);
        assert_eq!(smap_source(SMAP, 42).as_deref(), Some("kotlin/StandardKt__StandardKt"));
        assert_eq!(smap_source(SMAP, 44).as_deref(), Some("kotlin/StandardKt__StandardKt"), "a repeated range");
        assert_eq!(smap_source(SMAP, 45).as_deref(), Some("com/example/orders/UtilKt"));
        assert_eq!(smap_source(SMAP, 46), None);
        assert!(is_library("kotlin/StandardKt__StandardKt") && !is_library("com/example/orders/UtilKt"));
        assert_eq!(smap_source("", 3), None);
    }

    #[test]
    fn runtime_classes_are_stepped_out_of() {
        assert!(is_runtime("kotlin.LazyKt") && is_runtime("java.lang.invoke.DirectMethodHandle"));
        assert!(is_runtime("com.example.orders.BasketKt$$Lambda/0x000071"));
        assert!(!is_runtime("com.example.orders.BasketKt") && !is_runtime("kotlinish.Util"));
    }

    #[test]
    fn step_into_leaves_the_runtime_and_goes_on() {
        let runtime = HiddenStep::Runtime("kotlin.LazyKt".into());
        let mut into = StepThrough::new(StepDepth::Into);
        assert_eq!(into.next(Some(&runtime)), Some(StepDepth::Out));
        assert_eq!(into.next(None), Some(StepDepth::Into), "back in the caller, mid-line");
        assert_eq!(into.next(None), None);

        let mut over = StepThrough::new(StepDepth::Over);
        assert_eq!(over.next(Some(&runtime)), Some(StepDepth::Out), "returned into the runtime");
        assert_eq!(over.next(None), None);
        let inlined = HiddenStep::Inlined("kotlin/StandardKt".into());
        assert_eq!(StepThrough::new(StepDepth::Over).next(Some(&inlined)), Some(StepDepth::Over));
        assert_eq!(StepThrough::new(StepDepth::Out).next(Some(&inlined)), Some(StepDepth::Over));
        let bridge = HiddenStep::Bridge("price$default".into());
        assert_eq!(StepThrough::new(StepDepth::Into).next(Some(&bridge)), Some(StepDepth::Into));

        let mut endless = StepThrough::new(StepDepth::Over);
        let stops = std::iter::from_fn(|| endless.next(Some(&inlined))).count();
        assert_eq!(stops as u32, StepThrough::LIMIT);
    }

    #[test]
    fn default_stubs_and_accessors_are_bridges() {
        assert!(is_bridge_name("price$default") && is_bridge_name("access$getTotal$p"));
        assert!(!is_bridge_name("price") && !is_bridge_name("price$lambda$0"));
    }
}
