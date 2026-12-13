import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";

const repoRoot = fileURLToPath(new URL("../", import.meta.url));
const TAIL_LIMIT = 65_536;
const GRADLE_MIN_JAVA_MAJOR = 21;
const GRADLE_MAX_JAVA_MAJOR = 26;
const PREFERRED_JAVA_MAJORS = [21, 25, 24, 23, 22, 26];

export function parseAndroidBuildArgs(args) {
  const options = new Map();
  for (let i = 0; i < args.length; i += 2) {
    const [flag, value] = args.slice(i, i + 2);
    const allowed = flag === "--abi" ? ["x86_64", "arm64"] : flag === "--mode" ? ["debug", "release"] : [];
    if (!allowed.includes(value) || options.has(flag)) {
      throw new Error("Usage: build-android-apk.mjs [--abi x86_64|arm64] [--mode debug|release]");
    }
    options.set(flag, value);
  }
  return {
    abi: options.get("--abi") ?? "x86_64",
    mode: options.get("--mode") ?? "debug",
  };
}

export function resolveAndroidTargetSpec(abi, mode) {
  const modeCap = mode === "release" ? "Release" : "Debug";
  if (abi === "arm64") {
    return {
      abi: "arm64",
      mode,
      tauriTarget: "aarch64",
      rustTriple: "aarch64-linux-android",
      jniAbiDir: "arm64-v8a",
      gradleVariant: "Arm64" + modeCap,
    };
  }
  if (abi === "x86_64") {
    return {
      abi: "x86_64",
      mode,
      tauriTarget: "x86_64",
      rustTriple: "x86_64-linux-android",
      jniAbiDir: "x86_64",
      gradleVariant: "X86_64" + modeCap,
    };
  }
  throw new Error("Unsupported Android ABI: " + abi);
}

export function extractWindowsSymlinkFallbackSource(platform, output, expectedFilename = "libshuyu_lib.so") {
  if (platform !== "win32") return undefined;
  const match = output.match(/Failed to create a symbolic link from "([^"]+)" to file "([^"]+)"/i);
  if (!match) return undefined;
  const sourcePath = match[1].replace(/\\\\/g, "\\");
  if (path.win32.basename(sourcePath) !== expectedFilename) return undefined;
  return sourcePath;
}

function parseJavaMajorVersion(versionString) {
  const trimmed = versionString?.trim();
  if (!trimmed) return undefined;
  const match = trimmed.match(/^1\.(\d+)|^(\d+)/);
  if (!match) return undefined;
  const major = Number.parseInt(match[1] ?? match[2], 10);
  return Number.isFinite(major) ? major : undefined;
}

function resolveJavaHomeLayout(dir, platform) {
  const javaExe = platform === "win32" ? "java.exe" : "java";
  const javacExe = platform === "win32" ? "javac.exe" : "javac";
  const homebrewHome = path.join(dir, "libexec", "openjdk.jdk", "Contents", "Home");
  for (const home of [homebrewHome, dir]) {
    const javaBin = path.join(home, "bin", javaExe);
    const releasePath = path.join(home, "release");
    if (fs.existsSync(javaBin) && fs.existsSync(releasePath)) {
      return { javaHome: home, javaBin, releasePath, hasCompiler: fs.existsSync(path.join(home, "bin", javacExe)) };
    }
  }
  const directBin = path.join(dir, "bin", javaExe);
  if (fs.existsSync(directBin)) {
    return { javaHome: dir, javaBin: directBin, releasePath: undefined, hasCompiler: fs.existsSync(path.join(dir, "bin", javacExe)) };
  }
  return undefined;
}

function inspectJavaHome(dir, platform, { requireRelease = false, requireCompiler = false } = {}) {
  if (!dir) return undefined;
  const layout = resolveJavaHomeLayout(dir, platform);
  if (!layout) return undefined;
  if (requireRelease && !layout.releasePath) return undefined;
  if (requireCompiler && !layout.hasCompiler) return undefined;
  if (layout.releasePath) {
    try {
      const content = fs.readFileSync(layout.releasePath, "utf8");
      const match = content.match(/^JAVA_VERSION="([^"]+)"/m);
      const major = parseJavaMajorVersion(match?.[1]);
      if (major !== undefined) return { javaHome: layout.javaHome, major, hasCompiler: layout.hasCompiler };
    } catch {
      // Fall back to invoking `java -version` below.
    }
  }
  const res = spawnSync(layout.javaBin, ["-version"], { encoding: "utf8" });
  if (res.status !== 0) return undefined;
  const combined = `${res.stderr ?? ""}\n${res.stdout ?? ""}`;
  const match = combined.match(/version\s+"([^"]+)"/i);
  const major = parseJavaMajorVersion(match?.[1]);
  return major !== undefined ? { javaHome: layout.javaHome, major, hasCompiler: layout.hasCompiler } : undefined;
}

function listSubdirs(parent, suffix = "") {
  if (!parent || !fs.existsSync(parent)) return [];
  try {
    return fs.readdirSync(parent, { withFileTypes: true })
      .filter((entry) => entry.isDirectory() || entry.isSymbolicLink())
      .map((entry) => (suffix ? path.join(parent, entry.name, suffix) : path.join(parent, entry.name)));
  } catch {
    return [];
  }
}

export function discoverJavaHomeCandidates(platform = process.platform, env = process.env) {
  if (platform === "darwin") {
    return [
      "/opt/homebrew/opt/openjdk@21",
      "/usr/local/opt/openjdk@21",
      ...listSubdirs(path.join(os.homedir(), "Library", "Java", "JavaVirtualMachines"), path.join("Contents", "Home")),
      ...listSubdirs("/Library/Java/JavaVirtualMachines", path.join("Contents", "Home")),
      "/Applications/Android Studio.app/Contents/jbr/Contents/Home",
    ];
  }
  if (platform === "linux") {
    return listSubdirs("/usr/lib/jvm");
  }
  if (platform === "win32") {
    const programFiles = env.ProgramFiles || "C:\\Program Files";
    const scoopRoot = env.SCOOP?.trim()
      || (env.USERPROFILE?.trim() ? path.join(env.USERPROFILE, "scoop") : path.join(os.homedir(), "scoop"));
    const scoopGlobalRoot = env.SCOOP_GLOBAL?.trim()
      || (env.ProgramData?.trim() ? path.join(env.ProgramData, "scoop") : undefined);
    return [
      path.join(programFiles, "Android", "Android Studio", "jbr"),
      ...listSubdirs(path.join(programFiles, "Eclipse Adoptium")),
      ...listSubdirs(path.join(programFiles, "Microsoft")),
      ...listSubdirs(path.join(programFiles, "Java")),
      ...listSubdirs(path.join(scoopRoot, "apps"), "current"),
      ...(scoopGlobalRoot ? listSubdirs(path.join(scoopGlobalRoot, "apps"), "current") : []),
    ];
  }
  return [];
}

function isSupportedGradleJava(major) {
  return major !== undefined && major >= GRADLE_MIN_JAVA_MAJOR && major <= GRADLE_MAX_JAVA_MAJOR;
}

function probePathJavaMajor(env, platform) {
  const javaExe = platform === "win32" ? "java.exe" : "java";
  const res = spawnSync(javaExe, ["-version"], { encoding: "utf8", env });
  if (res.status !== 0) return undefined;
  const combined = `${res.stderr ?? ""}\n${res.stdout ?? ""}`;
  const match = combined.match(/version\s+"([^"]+)"/i);
  return parseJavaMajorVersion(match?.[1]);
}

function probePathJavaHome(env, platform, { requireCompiler = true } = {}) {
  const pathEntry = Object.entries(env).find(([key]) => key.toLowerCase() === "path");
  if (!pathEntry?.[1]?.trim()) return undefined;
  const probeEnv = { ...env };
  delete probeEnv.JAVA_HOME;
  const javaExe = platform === "win32" ? "java.exe" : "java";
  const res = spawnSync(javaExe, ["-XshowSettings:properties", "-version"], { encoding: "utf8", env: probeEnv });
  if (res.status !== 0) return undefined;
  const combined = `${res.stderr ?? ""}\n${res.stdout ?? ""}`;
  const homeMatch = combined.match(/^\s*java\.home\s*=\s*(.+)$/m);
  const home = homeMatch?.[1]?.trim();
  return home ? inspectJavaHome(home, platform, { requireCompiler }) : undefined;
}

export function resolveGradleJavaHome(env, candidates, platform = process.platform) {
  const resolvedCandidates = candidates ?? discoverJavaHomeCandidates(platform, env);
  const currentJavaHome = env.JAVA_HOME?.trim() || undefined;
  const current = currentJavaHome ? inspectJavaHome(currentJavaHome, platform) : undefined;
  if (current && current.hasCompiler && isSupportedGradleJava(current.major)) {
    return { javaHome: currentJavaHome, major: current.major, overridden: false };
  }

  const activePathInfo = !currentJavaHome ? probePathJavaHome(env, platform, { requireCompiler: false }) : undefined;
  const currentMajor = current?.major ?? activePathInfo?.major ?? (!currentJavaHome ? probePathJavaMajor(env, platform) : undefined);
  if (!currentJavaHome && activePathInfo?.hasCompiler && isSupportedGradleJava(currentMajor)) {
    return { javaHome: undefined, major: currentMajor, overridden: false };
  }

  const valid = [];
  for (const candidate of resolvedCandidates) {
    const info = inspectJavaHome(candidate, platform, { requireCompiler: true });
    if (info && isSupportedGradleJava(info.major)) {
      valid.push(info);
    }
  }
  const probedPathHome = probePathJavaHome(env, platform);
  if (probedPathHome && isSupportedGradleJava(probedPathHome.major)) {
    valid.push(probedPathHome);
  }
  const pathValue = Object.entries(env).find(([key]) => key.toLowerCase() === "path")?.[1] ?? "";
  const pathCandidates = pathValue
    .split(path.delimiter)
    .map((dir) => dir.trim())
    .filter(Boolean)
    .map((dir) => path.resolve(dir))
    .filter((dir) => path.basename(dir).toLowerCase() === "bin")
    .map((dir) => path.dirname(dir));
  for (const candidate of pathCandidates) {
    const info = inspectJavaHome(candidate, platform, { requireRelease: true, requireCompiler: true });
    if (info && isSupportedGradleJava(info.major)) {
      valid.push(info);
    }
  }
  valid.sort((a, b) => {
    const rankA = PREFERRED_JAVA_MAJORS.indexOf(a.major);
    const rankB = PREFERRED_JAVA_MAJORS.indexOf(b.major);
    return (rankA === -1 ? 999 : rankA) - (rankB === -1 ? 999 : rankB);
  });

  if (valid.length > 0) {
    return {
      javaHome: valid[0].javaHome,
      major: valid[0].major,
      overridden: true,
      previousJavaHome: currentJavaHome,
      previousMajor: currentMajor,
    };
  }

  if (currentMajor !== undefined) {
    throw new Error(
      `Gradle requires JDK ${GRADLE_MIN_JAVA_MAJOR}-${GRADLE_MAX_JAVA_MAJOR}, but ${currentJavaHome ? `JAVA_HOME (${currentJavaHome})` : "java on PATH"} is JDK ${currentMajor}. Install JDK 21 or set JAVA_HOME to a compatible JDK.`,
    );
  }
  return { javaHome: currentJavaHome, major: undefined, overridden: false };
}

function pipeWithTail(stream, dest, onChunk) {
  stream.setEncoding("utf8");
  stream.on("data", (text) => {
    onChunk(text);
    if (!dest.write(text)) {
      stream.pause();
      dest.once("drain", () => stream.resume());
    }
  });
}

function runStreaming(command, args, options) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { ...options, stdio: ["inherit", "pipe", "pipe"] });
    let stdoutTail = "";
    let stderrTail = "";
    pipeWithTail(child.stdout, process.stdout, (text) => { stdoutTail = (stdoutTail + text).slice(-TAIL_LIMIT); });
    pipeWithTail(child.stderr, process.stderr, (text) => { stderrTail = (stderrTail + text).slice(-TAIL_LIMIT); });
    child.on("error", reject);
    child.on("close", (code, signal) => resolve({ status: code, signal, stdoutTail, stderrTail }));
  });
}

async function buildAndroidApk({ abi, mode }) {
  const spec = resolveAndroidTargetSpec(abi, mode);
  const env = { ...process.env };
  env.ANDROID_HOME ||= env.ANDROID_SDK_ROOT;
  if (!env.ANDROID_HOME) throw new Error("Set ANDROID_HOME to the Android SDK directory");
  const ndkRoot = path.join(env.ANDROID_HOME, "ndk");
  if (!env.NDK_HOME && fs.existsSync(ndkRoot)) {
    const versions = fs.readdirSync(ndkRoot).filter((entry) => /^\d+\.\d+\.\d+$/.test(entry))
      .sort((a, b) => a.localeCompare(b, "en", { numeric: true }));
    if (versions.length) env.NDK_HOME = path.join(ndkRoot, versions.at(-1));
  }
  if (!env.NDK_HOME) throw new Error("Install the Android NDK or set NDK_HOME");

  const javaSelection = resolveGradleJavaHome(env);
  if (javaSelection.overridden && javaSelection.javaHome) {
    const prevDesc = javaSelection.previousJavaHome
      ? `${javaSelection.previousJavaHome}${javaSelection.previousMajor ? ` (JDK ${javaSelection.previousMajor})` : ""}`
      : `PATH${javaSelection.previousMajor ? ` (JDK ${javaSelection.previousMajor})` : ""}`;
    console.log(
      `Active Java ${prevDesc} is incompatible with Gradle (requires JDK ${GRADLE_MIN_JAVA_MAJOR}-${GRADLE_MAX_JAVA_MAJOR}); using JDK ${javaSelection.major} at ${javaSelection.javaHome}`,
    );
    env.JAVA_HOME = javaSelection.javaHome;
    const pathKey = Object.keys(env).find((key) => key.toLowerCase() === "path") ?? "PATH";
    const javaBinDir = path.join(javaSelection.javaHome, "bin");
    env[pathKey] = env[pathKey] ? `${javaBinDir}${path.delimiter}${env[pathKey]}` : javaBinDir;
  }

  const signingVars = ["ANDROID_KEYSTORE_PATH", "ANDROID_KEYSTORE_PASSWORD", "ANDROID_KEY_ALIAS", "ANDROID_KEY_PASSWORD"];
  if (mode === "debug") {
    for (const key of signingVars) delete env[key];
  }
  const signing = signingVars.some((key) => env[key]);
  if (signing) {
    if (!signingVars.every((key) => env[key]?.trim())) throw new Error("Set all four ANDROID_* signing variables");
    env.ANDROID_KEYSTORE_PATH = path.resolve(env.ANDROID_KEYSTORE_PATH);
    if (!fs.statSync(env.ANDROID_KEYSTORE_PATH).isFile()) throw new Error("Android keystore must be a file");
  }

  const cli = path.join(repoRoot, "node_modules/@tauri-apps/cli/tauri.js");
  const tauriRes = await runStreaming(
    process.execPath,
    [
      cli, "android", "build", "--apk", "--split-per-abi", "--target", spec.tauriTarget,
      ...(mode === "debug" ? ["--debug"] : []),
    ],
    { cwd: repoRoot, env },
  );

  if (tauriRes.signal || tauriRes.status !== 0) {
    if (tauriRes.signal) {
      throw new Error(`tauri android build terminated by signal ${tauriRes.signal}`);
    }
    const builtSo = extractWindowsSymlinkFallbackSource(process.platform, tauriRes.stderrTail)
      ?? extractWindowsSymlinkFallbackSource(process.platform, tauriRes.stdoutTail);
    if (!builtSo || !fs.existsSync(builtSo)) {
      throw new Error(`tauri android build failed with exit code ${tauriRes.status ?? "null"}`);
    }

    const cxxShared = path.join(
      env.NDK_HOME, "toolchains", "llvm", "prebuilt", "windows-x86_64",
      "sysroot", "usr", "lib", spec.rustTriple, "libc++_shared.so",
    );
    if (!fs.existsSync(cxxShared)) {
      throw new Error("Required NDK C++ runtime missing: " + cxxShared);
    }

    console.log(`Windows symlink privilege unavailable; staging JNI libs (${spec.jniAbiDir}) by copy and assembling via Gradle...`);
    const gradleDir = path.join(repoRoot, "src-tauri", "gen", "android");
    const jniDir = path.join(gradleDir, "app", "src", "main", "jniLibs", spec.jniAbiDir);
    fs.mkdirSync(jniDir, { recursive: true });

    const destSo = path.join(jniDir, "libshuyu_lib.so");
    fs.rmSync(destSo, { force: true });
    fs.copyFileSync(builtSo, destSo);

    const destCxx = path.join(jniDir, "libc++_shared.so");
    fs.rmSync(destCxx, { force: true });
    fs.copyFileSync(cxxShared, destCxx);

    execFileSync(
      "cmd.exe",
      ["/d", "/c", "gradlew.bat", `assemble${spec.gradleVariant}`, "-x", `rustBuild${spec.gradleVariant}`, "--no-daemon"],
      { cwd: gradleDir, env, stdio: "inherit" },
    );
  }

  const output = path.join(repoRoot, "src-tauri/gen/android/app/build/outputs/apk", spec.abi, mode);
  const metadata = JSON.parse(fs.readFileSync(path.join(output, "output-metadata.json"), "utf8"));
  const apkName = metadata.elements?.length === 1 ? metadata.elements[0].outputFile : undefined;
  if (!apkName || path.basename(apkName) !== apkName || !apkName.endsWith(".apk")) {
    throw new Error("Gradle did not report a valid APK");
  }
  const apkSource = path.join(output, apkName);
  const artifactDir = path.join(repoRoot, "artifacts");
  fs.mkdirSync(artifactDir, { recursive: true });
  const dest = path.join(artifactDir, "shuyu-android-" + spec.abi + "-" + mode + ".apk");
  fs.copyFileSync(apkSource, dest);
  console.log("Created APK: " + dest + (mode === "release" && !signing ? " (unsigned)" : ""));
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  await buildAndroidApk(parseAndroidBuildArgs(process.argv.slice(2)));
}
