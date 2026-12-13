export function parseAndroidBuildArgs(args: string[]): { abi: "x86_64" | "arm64"; mode: "debug" | "release" };
export function resolveAndroidTargetSpec(abi: "x86_64" | "arm64", mode: "debug" | "release"): {
  abi: "x86_64" | "arm64";
  mode: "debug" | "release";
  tauriTarget: "x86_64" | "aarch64";
  rustTriple: "x86_64-linux-android" | "aarch64-linux-android";
  jniAbiDir: "x86_64" | "arm64-v8a";
  gradleVariant: string;
};
export function extractWindowsSymlinkFallbackSource(
  platform: string,
  output: string,
  expectedFilename?: string,
): string | undefined;
export function discoverJavaHomeCandidates(
  platform?: string,
  env?: Record<string, string | undefined>,
): string[];
export function resolveGradleJavaHome(
  env: Record<string, string | undefined>,
  candidates?: string[],
  platform?: string,
): {
  javaHome: string | undefined;
  major: number | undefined;
  overridden: boolean;
  previousJavaHome?: string;
  previousMajor?: number;
};
