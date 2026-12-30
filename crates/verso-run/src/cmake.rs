//! C and C++ projects that use CMake. What there is to build comes from its
//! file API, and the tests from CTest, whatever framework they are written
//! with.

use crate::presets::{self, Presets};
use crate::{
    Kind, Mode, Modes, Outcome, Program, Spot, Step, System, Task, What, ask_step, read_json,
    visual_studio,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

pub struct CMake;

/// One mode: a preset, or a type of build such as Debug.
struct Setup {
    /// Stays the same between runs of Verso.
    id: String,
    name: String,
    folder: PathBuf,
    /// When the folder was last configured, if ever. It may have failed.
    used: Option<SystemTime>,
    configuration: Wanted,
    /// The target of Visual Studio's compiler, if it is needed.
    visual_studio: Option<String>,
    /// The same if what is known about the folder is forgotten.
    visual_studio_anew: Option<String>,
    /// What was said when the folder was first configured. The presets say it
    /// again themselves.
    first: Vec<String>,
    /// The presets it uses, if the project has any.
    preset: Option<Preset>,
}

/// Which of the configurations in a build folder belong to a mode.
enum Wanted {
    All,
    One(String),
}

struct Preset {
    configure: String,
    build: Option<presets::Use>,
    tests: Vec<presets::Use>,
}

/// What CMake builds in a folder.
struct Build {
    /// Debug or Release, for example. Some generators have several at once.
    configurations: Vec<Configuration>,
    /// Whether the folder has more of them than the mode uses.
    several: bool,
}

struct Configuration {
    name: String,
    targets: Vec<Target>,
}

struct Target {
    name: String,
    /// Where the program will be, if it is one.
    program: Option<PathBuf>,
    /// The full paths of its files.
    sources: Vec<PathBuf>,
}

/// What is known about a build folder from its cache.
struct Cache {
    folder: PathBuf,
    changed: SystemTime,
    text: String,
}

impl Cache {
    fn read(folder: &Path) -> Option<Self> {
        let path = folder.join("CMakeCache.txt");
        Some(Self {
            folder: folder.to_owned(),
            text: fs::read_to_string(&path).ok()?,
            changed: fs::metadata(path).and_then(|data| data.modified()).ok()?,
        })
    }

    fn get(&self, name: &str) -> Option<&str> {
        let mut lines = self.text.lines();
        let value = lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        let value = value.split_once('=')?.1.trim();
        (!value.is_empty()).then_some(value)
    }

    /// The types it can build. Most generators have one for each folder.
    fn types(&self) -> Vec<String> {
        let generator = self.get("CMAKE_GENERATOR").unwrap_or_default();
        let several = ["Visual Studio", "Xcode", "Ninja Multi-Config"];
        if several.iter().any(|name| generator.starts_with(name)) {
            let types = self.get("CMAKE_CONFIGURATION_TYPES");
            let types = types.unwrap_or("Debug;Release;MinSizeRel;RelWithDebInfo");
            return types.split(';').map(str::to_owned).collect();
        }
        vec![self.get("CMAKE_BUILD_TYPE").unwrap_or_default().to_owned()]
    }

    /// The arguments without which the folder would become another one.
    fn first(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        for (option, name) in [("-G", "GENERATOR"), ("-A", "GENERATOR_PLATFORM")] {
            if let Some(value) = self.get(&format!("CMAKE_{name}")) {
                arguments.extend([option.to_owned(), value.to_owned()]);
            }
        }
        if let Some(file) = self.get("CMAKE_TOOLCHAIN_FILE") {
            arguments.push(format!("-DCMAKE_TOOLCHAIN_FILE={file}"));
        }
        arguments
    }

    fn visual_studio(&self) -> Option<String> {
        visual_studio(
            self.get("CMAKE_GENERATOR"),
            self.get("CMAKE_CXX_COMPILER"),
            None,
        )
    }
}

fn visual_studio(
    generator: Option<&str>,
    compiler: Option<&str>,
    architecture: Option<&str>,
) -> Option<String> {
    let arm = cfg!(target_arch = "aarch64");
    visual_studio::target(generator, compiler, architecture, arm)
}

/// The build folders in the usual places.
fn build_folders(project: &Path) -> Vec<Cache> {
    let below = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let folders = entries.map(|entry| entry.path());
        folders.filter(|path| path.is_dir()).collect::<Vec<_>>()
    };
    let near = below(project);
    let is_build = |folder: &&PathBuf| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        name.contains("build") || name == "out"
    };
    let deeper: Vec<_> = near
        .iter()
        .filter(is_build)
        .flat_map(|f| below(f))
        .collect();
    // Visual Studio puts them into `out/build/<name>`.
    let deepest: Vec<_> = deeper
        .iter()
        .filter(is_build)
        .flat_map(|f| below(f))
        .collect();
    let Ok(source) = project.canonicalize() else {
        return Vec::new();
    };
    let all = near.into_iter().chain(deeper).chain(deepest);
    let caches = all.filter_map(|folder| {
        let cache = Cache::read(&folder)?;
        // Not one of a library that is built along.
        let home = Path::new(cache.get("CMAKE_HOME_DIRECTORY")?);
        let same = home.canonicalize().is_ok_and(|home| home == source);
        same.then_some(cache)
    });
    let mut caches: Vec<_> = caches.collect();
    caches.sort_by_key(|cache| std::cmp::Reverse(cache.changed));
    caches
}

/// The modes of a project without presets.
fn types(project: &Path) -> Vec<Setup> {
    let caches = build_folders(project);
    let mut names = ["Debug", "Release", "RelWithDebInfo", "MinSizeRel"]
        .map(str::to_owned)
        .to_vec();
    for name in caches.iter().flat_map(Cache::types) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let setups = names.into_iter().map(|name| {
        let cache = caches.iter().find(|cache| cache.types().contains(&name));
        // The first one gets the usual folder.
        let folder = match caches.is_empty() {
            true => project.join("build"),
            false => project.join("build").join(name.to_lowercase()),
        };
        Setup {
            id: name.clone(),
            folder: cache.map_or(folder, |cache| cache.folder.clone()),
            used: cache.map(|cache| cache.changed),
            visual_studio: cache.and_then(Cache::visual_studio),
            visual_studio_anew: cache.and_then(Cache::visual_studio),
            first: cache.map(Cache::first).unwrap_or_default(),
            preset: None,
            configuration: Wanted::One(name.clone()),
            name: match name.is_empty() {
                true => "No build type".into(),
                false => name,
            },
        }
    });
    setups.collect()
}

/// The modes of a project with presets. The reader chooses how to build, and
/// the rest follows from it.
fn from_presets(project: &Path) -> Result<Vec<Setup>, String> {
    let Presets {
        configure,
        build,
        test,
    } = presets::read(project)?;
    let setup = |configure: &presets::Configure, build: Option<&presets::Use>| {
        let cache = Cache::read(&configure.folder);
        let architecture = configure.architecture.as_deref();
        let cached = |name| cache.as_ref().and_then(|cache| cache.get(name));
        let configuration = build.and_then(|build| build.configuration.clone());
        let fits = |test: &&presets::Use| {
            let both = test.configuration.as_ref().zip(configuration.as_ref());
            let differ = both.is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b));
            test.configure == configure.name && !differ
        };
        let mut tests: Vec<_> = test.iter().filter(fits).cloned().collect();
        // A single test is less likely to be left out by the first one.
        tests.sort_by_key(|test| test.filter);
        let (kind, name, title) = match build {
            Some(build) => ("build", &build.name, &build.title),
            None => ("configure", &configure.name, &configure.title),
        };
        Setup {
            id: format!("{kind}:{name}"),
            name: title.clone(),
            folder: configure.folder.clone(),
            used: cache.as_ref().map(|cache| cache.changed),
            configuration: match build {
                Some(_) => Wanted::One(configuration.unwrap_or_default()),
                None => Wanted::All,
            },
            visual_studio: visual_studio(
                cached("CMAKE_GENERATOR").or(configure.generator.as_deref()),
                cached("CMAKE_CXX_COMPILER").or(configure.compiler.as_deref()),
                architecture,
            ),
            visual_studio_anew: visual_studio(
                configure.generator.as_deref(),
                configure.compiler.as_deref(),
                architecture,
            ),
            first: Vec::new(),
            preset: Some(Preset {
                configure: configure.name.clone(),
                build: build.cloned(),
                tests,
            }),
        }
    };
    let mut setups = Vec::new();
    for configure in &configure {
        let own = build
            .iter()
            .filter(|build| build.configure == configure.name);
        let before = setups.len();
        setups.extend(own.map(|build| setup(configure, Some(build))));
        if setups.len() == before {
            setups.push(setup(configure, None));
        }
    }
    // Names that are shown twice say nothing.
    let titles: Vec<_> = setups.iter().map(|setup| setup.name.clone()).collect();
    for setup in &mut setups {
        if titles.iter().filter(|title| **title == setup.name).count() > 1 {
            setup.name = setup.id.split_once(':').map_or("", |id| id.1).to_owned();
        }
    }
    Ok(setups)
}

fn setups(project: &Path) -> Result<Vec<Setup>, String> {
    match presets::exist(project) {
        true => from_presets(project),
        false => Ok(types(project)),
    }
}

/// The mode that was chosen, or else the one that was configured last.
fn current<'a>(setups: &'a [Setup], mode: Option<&str>) -> Option<&'a Setup> {
    let chosen = setups.iter().find(|setup| Some(&setup.id[..]) == mode);
    let used = setups.iter().filter(|setup| setup.used.is_some());
    // The first one of those that share a folder.
    chosen.or_else(|| used.rev().max_by_key(|setup| setup.used))
}

/// A step that finds CMake, and the compiler where that takes more.
pub fn step(
    program: &str,
    arguments: Vec<String>,
    project: &Path,
    visual_studio: Option<String>,
) -> Step {
    static FOUND: LazyLock<bool> = LazyLock::new(|| {
        let paths = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&paths).any(|path| path.join("cmake.exe").is_file())
    });
    // Visual Studio brings one along that only its command prompt finds.
    let hidden = cfg!(windows) && !*FOUND;
    Step {
        visual_studio: visual_studio.or(hidden.then(|| "x64".into())),
        ..Step::new(program, arguments, project, true)
    }
}

/// The latest answer of the file API.
fn index(folder: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(folder.join(".cmake/api/v1/reply")).ok()?;
    let paths = entries.flatten().map(|entry| entry.path());
    let is_index = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("index-")
    };
    paths.filter(is_index).max()
}

fn read(path: &Path) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    read_json(&bytes, "what CMake says")
}

impl Build {
    /// Reads what there is to build, or nothing before it was configured.
    fn read(setup: &Setup, project: &Path) -> Result<Option<Self>, String> {
        if !setup.is_ready() {
            return Ok(None);
        }
        let folder = &setup.folder;
        let kind = MODEL;
        let answered = |index: &Value| {
            let file = &index["reply"][CLIENT][kind]["jsonFile"];
            file.as_str().map(str::to_owned)
        };
        let known = index(folder).and_then(|index| answered(&read(&index).ok()?));
        let model = match known {
            Some(model) => model,
            None => {
                // It answers when it configures the next time.
                ask_step(&setup.configure(project))?;
                let index = index(folder).ok_or("CMake did not say what it builds.")?;
                answered(&read(&index)?).ok_or("CMake did not say what it builds.")?
            }
        };
        let replies = folder.join(".cmake/api/v1/reply");
        let model = read(&replies.join(model))?;
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let source = PathBuf::from(text(&model["paths"]["source"]));
        let mut found = list(&model["configurations"]);
        let several = found.len() > 1;
        if let Wanted::One(wanted) = &setup.configuration {
            let is = |found: &Value| text(&found["name"]).eq_ignore_ascii_case(wanted);
            let index = found.iter().position(is).unwrap_or(0);
            found = found.into_iter().skip(index).take(1).collect();
        }
        let mut configurations = Vec::new();
        for configuration in found {
            let mut targets = Vec::new();
            for target in list(&configuration["targets"]) {
                let target = read(&replies.join(text(&target["jsonFile"])))?;
                let program = text(&target["type"]) == "EXECUTABLE";
                let program = program.then(|| folder.join(text(&target["artifacts"][0]["path"])));
                let sources = list(&target["sources"]);
                let sources = sources.iter().map(|s| source.join(text(&s["path"])));
                targets.push(Target {
                    name: text(&target["name"]),
                    program,
                    sources: sources.collect(),
                });
            }
            configurations.push(Configuration {
                name: text(&configuration["name"]),
                targets,
            });
        }
        Ok(Some(Self {
            configurations,
            several,
        }))
    }

    /// What a task is called after, besides its name.
    fn mode(&self, setup: &Setup, configuration: &str) -> String {
        match self.configurations.len() {
            0 | 1 => setup.name.clone(),
            _ => format!("{}, {configuration}", setup.name),
        }
    }

    /// Builds one target, or everything.
    fn build(
        &self,
        setup: &Setup,
        configuration: &str,
        target: Option<&str>,
        project: &Path,
    ) -> Step {
        let preset = setup.preset.as_ref().and_then(|p| p.build.as_ref());
        let mut arguments = vec!["--build".into()];
        match preset {
            Some(preset) => arguments.extend(["--preset".into(), preset.name.clone()]),
            None => arguments.push(setup.shown(project)),
        }
        let known = preset.is_some_and(|p| !self.several || p.configuration.is_some());
        if !configuration.is_empty() && !known {
            arguments.extend(["--config".into(), configuration.to_owned()]);
        }
        if let Some(target) = target {
            arguments.extend(["--target".into(), target.to_owned()]);
        }
        if !preset.is_some_and(|preset| preset.jobs) {
            // Without a number, Make would start everything at once.
            let jobs = std::thread::available_parallelism().map_or(4, |jobs| jobs.get());
            arguments.extend(["--parallel".into(), jobs.to_string()]);
        }
        setup.step("cmake", arguments, project)
    }

    fn program(
        &self,
        setup: &Setup,
        configuration: &str,
        target: &Target,
        project: &Path,
    ) -> Option<Task> {
        let program = target.program.as_ref()?.display().to_string();
        let run = Step {
            heavy: false,
            ..setup.step(&program, Vec::new(), project)
        };
        Some(Task {
            name: format!("Run {}", target.name),
            detail: String::new(),
            mode: self.mode(setup, configuration),
            kind: Kind::Program,
            steps: vec![
                self.build(setup, configuration, Some(&target.name), project),
                run,
            ],
            spot: None,
            system: Some(&CMake),
        })
    }
}

impl Setup {
    fn step(&self, program: &str, arguments: Vec<String>, project: &Path) -> Step {
        step(program, arguments, project, self.visual_studio.clone())
    }

    /// Whether it was configured, and to the end. CMake remembers what it found
    /// even if it fails, but writes down what to build only if it does not.
    fn is_ready(&self) -> bool {
        let written = self.folder.join("CMakeFiles/TargetDirectories.txt");
        self.used.is_some() && (written.is_file() || index(&self.folder).is_some())
    }

    fn configure(&self, project: &Path) -> Step {
        let mut arguments;
        if let Some(preset) = &self.preset {
            arguments = vec!["--preset".into(), preset.configure.clone()];
        } else {
            arguments = ["-S", ".", "-B"].map(str::to_owned).to_vec();
            arguments.push(self.shown(project));
            if self.used.is_none() {
                // Most generators would leave out what a debugger needs.
                arguments.push(format!("-DCMAKE_BUILD_TYPE={}", self.id));
            }
        }
        let query = self.folder.join(".cmake/api/v1/query");
        Step {
            asks: Some(query.join(CLIENT).join(MODEL)),
            ..self.step("cmake", arguments, project)
        }
    }

    /// Forgets the compiler, the options and everything else that CMake
    /// remembers of the folder. What was built stays.
    fn configure_anew(&self, project: &Path) -> Task {
        let shown = Path::new(&self.shown(project)).to_owned();
        let remembered = ["CMakeCache.txt", "CMakeFiles"];
        let remembered = remembered.map(|name| shown.join(name).display().to_string());
        let mut forget = ["-E", "rm", "-rf"].map(str::to_owned).to_vec();
        forget.extend(remembered);
        let mut configure = self.configure(project);
        if self.preset.is_none() && self.used.is_some() {
            configure.arguments.extend(self.first.iter().cloned());
            if !self.id.is_empty() {
                let build_type = format!("-DCMAKE_BUILD_TYPE={}", self.id);
                configure.arguments.push(build_type);
            }
        }
        configure.visual_studio.clone_from(
            &step(
                "cmake",
                Vec::new(),
                project,
                self.visual_studio_anew.clone(),
            )
            .visual_studio,
        );
        Task {
            name: "Configure from scratch".into(),
            steps: vec![self.step("cmake", forget, project), configure],
            ..self.configure_task(project)
        }
    }

    fn configure_task(&self, project: &Path) -> Task {
        Task {
            name: "Configure".into(),
            detail: "cmake".into(),
            mode: self.name.clone(),
            kind: Kind::Build,
            steps: vec![self.configure(project)],
            spot: None,
            system: Some(&CMake),
        }
    }

    /// Runs tests as a preset says, or those in the build folder.
    fn test(
        &self,
        preset: Option<&presets::Use>,
        configuration: &str,
        only: Option<String>,
        project: &Path,
    ) -> Step {
        let mut arguments = match preset {
            Some(preset) => vec!["--preset".into(), preset.name.clone()],
            None => vec!["--test-dir".into(), self.shown(project)],
        };
        let known = preset.is_some_and(|preset| preset.configuration.is_some());
        if !configuration.is_empty() && !known {
            arguments.extend(["-C".into(), configuration.to_owned()]);
        }
        arguments.push("--output-on-failure".into());
        if let Some(only) = only {
            arguments.extend(["-R".into(), only, "--no-tests=error".into()]);
        }
        self.step("ctest", arguments, project)
    }

    fn tests(&self) -> &[presets::Use] {
        self.preset.as_ref().map_or(&[], |preset| &preset.tests)
    }

    fn shown(&self, project: &Path) -> String {
        let short = self.folder.strip_prefix(project).unwrap_or(&self.folder);
        short.display().to_string()
    }
}

/// CTest takes a pattern, in which these mean something.
fn escape(name: &str) -> String {
    let mut escaped = String::new();
    for c in name.chars() {
        if r"\^$.[]|()*+?".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

const NOT_CONFIGURED: &str = "This is not configured yet. Choose Run > Configure.";

/// What the file API is asked for, and under which name.
const MODEL: &str = "codemodel-v2";
const CLIENT: &str = "client-verso";

impl System for CMake {
    fn markers(&self) -> &'static [&'static str] {
        &["CMakeLists.txt"]
    }

    fn reads(&self, extension: &str) -> bool {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "c" | "cc"
                | "cpp"
                | "cppm"
                | "cxx"
                | "h"
                | "hh"
                | "hpp"
                | "hxx"
                | "inl"
                | "ipp"
                | "ixx"
        )
    }

    fn name(&self) -> &'static str {
        "CMake"
    }

    fn modes(&self, folder: &Path, chosen: Option<&str>) -> Result<Modes, String> {
        let setups = setups(folder)?;
        let mode = |setup: &Setup| Mode {
            id: setup.id.clone(),
            name: setup.name.clone(),
        };
        Ok(Modes {
            word: match presets::exist(folder) {
                true => "Preset",
                false => "Mode",
            },
            current: current(&setups, chosen).map(|setup| setup.id.clone()),
            all: setups.iter().map(mode).collect(),
        })
    }

    fn prepare(&self, folder: &Path, mode: &str) -> Option<Task> {
        let setups = setups(folder).ok()?;
        let setup = setups.iter().find(|setup| setup.id == mode)?;
        (!setup.is_ready()).then(|| setup.configure_task(folder))
    }

    fn configures(&self) -> bool {
        true
    }

    fn configure(&self, folder: &Path, mode: Option<&str>, anew: bool) -> Result<Task, String> {
        let setups = setups(folder)?;
        // Without presets the first one is Debug.
        let only = setups.len() == 1 || !presets::exist(folder);
        let first = setups.first().filter(|_| only);
        let setup = current(&setups, mode).or(first);
        let setup = setup.ok_or("Choose a preset in Run > Preset first.")?;
        Ok(match anew {
            true => setup.configure_anew(folder),
            false => setup.configure_task(folder),
        })
    }

    fn tasks(&self, folder: &Path, mode: Option<&str>) -> Result<Vec<Task>, String> {
        let setups = setups(folder)?;
        let Some(setup) = current(&setups, mode) else {
            // Configuring one of them chooses it.
            let most = match presets::exist(folder) {
                true => setups.len(),
                false => 1,
            };
            let setups = setups.iter().take(most);
            return Ok(setups.map(|setup| setup.configure_task(folder)).collect());
        };
        let mut configure = vec![setup.configure_task(folder)];
        if setup.used.is_some() {
            configure.push(setup.configure_anew(folder));
        }
        // If it cannot be read, configuring again shows why.
        let Ok(Some(build)) = Build::read(setup, folder) else {
            return Ok(configure);
        };
        let mut tasks = Vec::new();
        for Configuration { name, targets } in &build.configurations {
            let task = |title: &str, detail: &str, kind, steps| Task {
                name: title.to_owned(),
                detail: detail.to_owned(),
                mode: build.mode(setup, name),
                kind,
                steps,
                spot: None,
                system: Some(&CMake),
            };
            let programs = targets.iter();
            tasks.extend(programs.filter_map(|target| build.program(setup, name, target, folder)));
            let everything = build.build(setup, name, None, folder);
            let tests = |preset: Option<&presets::Use>| {
                let detail = preset.map_or("", |preset| &preset.title);
                let test = setup.test(preset, name, None, folder);
                let steps = vec![everything.clone(), test];
                task("All tests", detail, Kind::Tests, steps)
            };
            match setup.tests() {
                [] => tasks.push(tests(None)),
                presets => tasks.extend(presets.iter().map(|preset| tests(Some(preset)))),
            }
            let steps = vec![everything.clone()];
            tasks.push(task("Build everything", "", Kind::Build, steps));
        }
        tasks.extend(configure);
        Ok(tasks)
    }

    fn task_at(&self, folder: &Path, spot: &Spot, mode: Option<&str>) -> Result<Task, String> {
        let setups = setups(folder)?;
        let setup = current(&setups, mode).ok_or(NOT_CONFIGURED)?;
        let build = Build::read(setup, folder)?.ok_or(NOT_CONFIGURED)?;
        let configuration = build.configurations.first().ok_or(NOT_CONFIGURED)?;
        let path = spot.path.canonicalize().unwrap_or(spot.path.clone());
        let same = |source: &PathBuf| {
            *source == path || source.canonicalize().is_ok_and(|source| source == path)
        };
        let mut targets = configuration.targets.iter();
        let target = targets.find(|target| target.sources.iter().any(same));
        let name = match &spot.what {
            What::Main => {
                let target = target.ok_or("No target of CMake contains this file.")?;
                let program = build.program(setup, &configuration.name, target, folder);
                return program.ok_or("CMake does not build a program from this file.".into());
            }
            What::Test(name) | What::Tests(name) => name,
        };
        // Tests with parameters have something before and after the name.
        let only = format!("(^|/){}($|/)", escape(name));
        let target = target.map(|target| &target.name[..]);
        let preset = setup.tests().first();
        Ok(Task {
            name: name.clone(),
            detail: target.unwrap_or_default().to_owned(),
            mode: build.mode(setup, &configuration.name),
            kind: Kind::Tests,
            steps: vec![
                build.build(setup, &configuration.name, target, folder),
                setup.test(preset, &configuration.name, Some(only), folder),
            ],
            spot: None,
            system: Some(&CMake),
        })
    }

    fn language(&self) -> &'static str {
        "cpp"
    }

    fn build_only(&self, task: &Task) -> Vec<Step> {
        // The last one runs what the others built.
        let count = task.steps.len().saturating_sub(1);
        task.steps[..count].to_vec()
    }

    fn programs(&self, task: &Task) -> Result<Vec<Program>, String> {
        let step = task.steps.last().ok_or("There is nothing to run.")?;
        if task.kind == Kind::Program {
            let path = PathBuf::from(&step.program);
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            return Ok(vec![Program {
                name: name.into_owned(),
                path,
                module: None,
                arguments: step.arguments.clone(),
                folder: step.folder.clone(),
                environment: BTreeMap::new(),
            }]);
        }
        let mut step = step.clone();
        step.arguments.push("--show-only=json-v1".into());
        let tests = read_json(&ask_step(&step)?, "what CTest says")?;
        let tests = tests["tests"].as_array().into_iter().flatten();
        let programs = tests.filter_map(|test| {
            let property = |name: &str| {
                let all = test["properties"].as_array()?;
                let property = all.iter().find(|property| property["name"] == name)?;
                Some(&property["value"])
            };
            if property("DISABLED").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            // It has none if it was not built.
            let mut command = test["command"].as_array()?.iter().filter_map(Value::as_str);
            let path = PathBuf::from(command.next()?);
            let folder = property("WORKING_DIRECTORY").and_then(Value::as_str);
            let set = property("ENVIRONMENT").and_then(Value::as_array);
            let set = set.into_iter().flatten().filter_map(Value::as_str);
            let set = set.filter_map(|set| set.split_once('='));
            Some(Program {
                name: test["name"].as_str()?.to_owned(),
                path,
                module: None,
                arguments: command.map(str::to_owned).collect(),
                folder: folder.map_or(step.folder.clone(), PathBuf::from),
                environment: set
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
            })
        });
        Ok(programs.collect())
    }

    fn outcome(&self, line: &str) -> Option<Outcome> {
        // Such as " 1/12 Test  #3: name .......   Passed    0.01 sec".
        let (before, rest) = line.split_once(" Test ")?;
        before.trim().split_once('/')?.0.parse::<u32>().ok()?;
        let (_, rest) = rest.trim_start().strip_prefix('#')?.split_once(": ")?;
        let (name, result) = rest.split_once(" ..").or_else(|| rest.split_once("..."))?;
        let result = result.trim_start_matches(['.', ' ']);
        if result.contains("Skipped") || result.contains("Disabled") {
            return None;
        }
        Some(Outcome {
            name: name.trim().to_owned(),
            passed: result.starts_with("Passed"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Chosen;

    #[test]
    fn results_are_read() {
        let read = |line| CMake.outcome(line).map(|o| (o.name, o.passed));
        let passed = " 1/12 Test  #3: Shape.Area .......   Passed    0.01 sec";
        assert_eq!(read(passed), Some(("Shape.Area".into(), true)));
        let failed = "1/1 Test #2: broken ...........***Failed   0.00 sec";
        assert_eq!(read(failed), Some(("broken".into(), false)));
        let skipped = "1/1 Test #2: later ...........***Skipped   0.00 sec";
        assert_eq!(read(skipped), None);
        assert_eq!(read("    Start 2: broken"), None);
        assert_eq!(escape("A.B"), r"A\.B");
    }

    /// Skipped where CMake or a compiler is missing.
    #[test]
    fn a_project_is_configured_built_and_tested() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let project = "cmake_minimum_required(VERSION 3.20)\nproject(small CXX)\n\
                       enable_testing()\nadd_executable(app app.cpp)\n\
                       add_executable(checks checks.cpp)\n\
                       add_test(NAME Good.One COMMAND checks)\n\
                       add_test(NAME Bad.One COMMAND checks bad)\n";
        fs::write(root.join("CMakeLists.txt"), project).unwrap();
        fs::write(root.join("app.cpp"), "int main() { return 0; }").unwrap();
        let checks = "int main(int count, char**) { return count - 1; }";
        fs::write(root.join("checks.cpp"), checks).unwrap();
        let names = |tasks: &[Task]| tasks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let tasks = CMake.tasks(&root, None).unwrap();
        assert_eq!(names(&tasks), ["Configure"]);
        let mut output = Vec::new();
        let mut run = |task: &Task| {
            let mut steps = task.steps.iter();
            steps.all(|step| {
                let terminal = verso_terminal::Terminal::new(Default::default());
                let ran = crate::run(step, &terminal, &mut |lines| output.extend(lines));
                ran.unwrap_or(false)
            })
        };
        if !run(&tasks[0]) {
            eprintln!("CMake does not work here");
            return;
        }
        let tasks = CMake.tasks(&root, None).unwrap();
        let found = names(&tasks);
        for name in ["Run app", "Run checks", "All tests", "Build everything"] {
            assert!(found.iter().any(|found| found == name), "{found:?}");
        }
        let app = tasks.iter().find(|task| task.name == "Run app").unwrap();
        assert!(run(app));
        let at = |path: &str, what| {
            let path = root.join(path);
            crate::task_at(&root, &Spot { path, what }, &Chosen::new()).unwrap()
        };
        assert!(run(&at("app.cpp", What::Main)));
        assert!(run(&at("checks.cpp", What::Test("Good.One".into()))));
        assert!(!run(&at("checks.cpp", What::Test("Bad.One".into()))));
        assert!(!run(&at("checks.cpp", What::Test("Missing".into()))));
        let bad = at("checks.cpp", What::Test("Bad.One".into()));
        let programs = bad.programs().unwrap();
        assert_eq!((programs.len(), bad.steps_before_debugging().len()), (1, 1));
        assert!(programs[0].path.is_file() && programs[0].folder.is_dir());
        assert_eq!(programs[0].arguments, ["bad"]);
        assert_eq!(at("app.cpp", What::Main).programs().unwrap()[0].name, "app");
        assert!(
            at("checks.cpp", What::Test("Missing".into()))
                .programs()
                .is_err()
        );
        let read = output.iter().filter_map(|line| CMake.outcome(line));
        let read: Vec<_> = read.map(|outcome| (outcome.name, outcome.passed)).collect();
        assert_eq!(read, [("Good.One".into(), true), ("Bad.One".into(), false)]);
    }
    fn run(task: &Task) -> (bool, Vec<String>) {
        let mut output = Vec::new();
        let mut steps = task.steps.iter();
        let terminal = verso_terminal::Terminal::new(Default::default());
        let passed = steps
            .all(|step| crate::run(step, &terminal, &mut |lines| output.extend(lines)) == Ok(true));
        (passed, output)
    }

    const PROJECT: &str = "cmake_minimum_required(VERSION 3.20)\nproject(small CXX)\n\
                           enable_testing()\nadd_executable(app app.cpp)\n\
                           add_test(NAME One COMMAND app)\n";

    /// Skipped where CMake or a compiler is missing.
    #[test]
    fn a_type_that_is_chosen_gets_its_own_folder() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::write(root.join("CMakeLists.txt"), PROJECT).unwrap();
        fs::write(root.join("app.cpp"), "int main() { return 0; }").unwrap();
        let choice = |chosen: &Chosen| crate::choices(&root, chosen).remove(0);
        let first = choice(&Chosen::new());
        assert_eq!((&first.title[..], &first.current), ("Mode", &None));
        if !run(&crate::tasks(&root, &Chosen::new()).0[0]).0 {
            eprintln!("CMake does not work here");
            return;
        }
        assert_eq!(choice(&Chosen::new()).current.as_deref(), Some("Debug"));
        let app = crate::tasks(&root, &Chosen::new()).0.remove(0);
        assert_eq!(app.about(), "Debug");

        let chosen = Chosen::from([(first.project.clone(), "Release".into())]);
        if let Some(configure) = crate::prepare(&root, &first.project, &chosen) {
            assert!(crate::again(&root, &app, &chosen).is_err());
            assert!(run(&configure).0);
            assert!(root.join("build/release/CMakeCache.txt").is_file());
        }
        assert!(crate::prepare(&root, &first.project, &chosen).is_none());
        let app = crate::again(&root, &app, &chosen).unwrap();
        assert_eq!(app.about(), "Release");
        assert!(run(&app).0);
        // Going back finds the first folder again.
        let chosen = Chosen::from([(first.project, "Debug".into())]);
        assert!(crate::prepare(&root, "CMake", &chosen).is_none());
        let shown = format!("{:?}", crate::again(&root, &app, &chosen).unwrap());
        assert!(
            shown.contains("cmake --build build --config Debug"),
            "{shown}"
        );
    }

    /// Skipped where CMake or a compiler is missing.
    #[test]
    fn a_project_that_failed_to_configure_can_be_configured_again() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let list = root.join("CMakeLists.txt");
        fs::write(&list, PROJECT).unwrap();
        fs::write(root.join("app.cpp"), "int main() { return 0; }").unwrap();
        let chosen = Chosen::from([("CMake".to_owned(), "Release".to_owned())]);
        if !run(&crate::unprepared(&root, &chosen).unwrap()).0 {
            eprintln!("CMake does not work here");
            return;
        }
        fs::remove_dir_all(root.join("build")).unwrap();
        fs::write(&list, format!("{PROJECT}message(FATAL_ERROR no)\n")).unwrap();
        assert!(!run(&crate::unprepared(&root, &chosen).unwrap()).0);
        let cache = root.join("build/CMakeCache.txt");
        assert!(cache.is_file());
        let names = || {
            let (tasks, problems) = crate::tasks(&root, &chosen);
            assert!(problems.is_empty(), "{problems:?}");
            tasks.into_iter().map(|task| task.name).collect::<Vec<_>>()
        };
        assert_eq!(names(), ["Configure", "Configure from scratch"]);

        fs::write(&list, PROJECT).unwrap();
        assert!(run(&crate::unprepared(&root, &chosen).unwrap()).0);
        assert!(crate::unprepared(&root, &chosen).is_none());
        assert!(names().contains(&"Run app".to_owned()));

        // What CMake remembers goes, but it is still the same kind of build.
        let text = fs::read_to_string(&cache).unwrap();
        fs::write(&cache, format!("{text}LEFT_OVER:STRING=1\n")).unwrap();
        let task = crate::configure(&root, &chosen, true).unwrap().remove(0);
        let (passed, output) = run(&task);
        assert!(passed, "{output:?}");
        let cache = Cache::read(&root.join("build")).unwrap();
        assert_eq!(cache.get("LEFT_OVER"), None);
        assert_eq!(cache.types(), ["Release"]);
        assert!(names().contains(&"Run app".to_owned()));
    }

    /// Skipped where CMake or a compiler is missing.
    #[test]
    fn presets_are_used_for_everything() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::write(root.join("CMakeLists.txt"), PROJECT).unwrap();
        fs::write(root.join("app.cpp"), "int main() { return 0; }").unwrap();
        let presets = r#"{ "version": 4, "include": ["more/base.json"],
            "configurePresets": [
              { "name": "debug", "displayName": "For debugging", "inherits": "base" },
              { "name": "plain", "inherits": "base" },
              { "name": "elsewhere", "inherits": "base",
                "condition": { "type": "const", "value": false } }],
            "buildPresets": [
              { "name": "one", "configurePreset": "debug", "jobs": 2 },
              { "name": "two", "configurePreset": "debug" },
              { "name": "none", "configurePreset": "elsewhere" }],
            "testPresets": [
              { "name": "few", "configurePreset": "debug",
                "filter": { "exclude": { "name": "One" } } },
              { "name": "all", "configurePreset": "debug" }] }"#;
        fs::write(root.join("CMakePresets.json"), presets).unwrap();
        fs::create_dir(root.join("more")).unwrap();
        let base = r#"{ "version": 4, "configurePresets": [
              { "name": "base", "hidden": true, "binaryDir": "${fileDir}/made/${presetName}",
                "cacheVariables": { "CMAKE_BUILD_TYPE": "Debug" } }] }"#;
        fs::write(root.join("more/base.json"), base).unwrap();
        let none = Chosen::new();
        let (tasks, problems) = crate::tasks(&root, &none);
        if !problems.is_empty() {
            eprintln!("CMake does not work here: {problems:?}");
            return;
        }
        let choice = crate::choices(&root, &none).remove(0);
        assert_eq!((&choice.title[..], &choice.current), ("Preset", &None));
        let ids: Vec<_> = choice.modes.iter().map(|mode| &mode.id[..]).collect();
        assert_eq!(ids, ["build:one", "build:two", "configure:plain"]);
        // Before one is configured, all of them can be.
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[2].steps[0].to_string(), "cmake --preset plain");

        let chosen = Chosen::from([(choice.project.clone(), "build:one".into())]);
        let configure = crate::prepare(&root, &choice.project, &chosen).unwrap();
        if !run(&configure).0 {
            eprintln!("CMake does not work here");
            return;
        }
        let (tasks, problems) = crate::tasks(&root, &chosen);
        assert!(problems.is_empty(), "{problems:?}");
        let shown: Vec<_> = tasks.iter().map(|task| format!("{task:?}")).collect();
        assert!(
            shown[0].starts_with("Run app (one): cmake --build --preset one --target app && "),
            "{shown:?}"
        );
        assert!(run(&tasks[0]).0);
        // The one that leaves nothing out comes first.
        assert!(shown[1].contains("ctest --preset all"), "{shown:?}");
        assert!(shown[2].contains("ctest --preset few"), "{shown:?}");
        let spot = Spot {
            path: root.join("app.cpp"),
            what: What::Test("One".into()),
        };
        let test = crate::task_at(&root, &spot, &chosen).unwrap();
        let (passed, output) = run(&test);
        assert!(passed, "{output:?}");
        // Without a choice, the one that was configured last is used.
        let choice = crate::choices(&root, &none).remove(0);
        assert_eq!(choice.current.as_deref(), Some("build:one"));
    }
}
