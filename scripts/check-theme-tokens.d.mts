export interface ThemeLintFiles {
  stylesCss: string;
  tsFiles?: Record<string, string>;
}

export function checkThemeTokens(files: ThemeLintFiles): string[];
export function loadThemeFiles(repoRoot: string): Required<ThemeLintFiles>;
