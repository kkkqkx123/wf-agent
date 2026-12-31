import { describe, expect, it } from 'vitest';
import { languageForPath } from './fs';

describe('languageForPath', () => {
	it('maps React and framework files to their protocol language ids', () => {
		expect(languageForPath('src/App.tsx')).toBe('typescriptreact');
		expect(languageForPath('src/App.jsx')).toBe('javascriptreact');
		expect(languageForPath('src/App.vue')).toBe('vue');
		expect(languageForPath('src/App.svelte')).toBe('svelte');
	});

	it('maps TypeScript and JavaScript extensions', () => {
		expect(languageForPath('a.ts')).toBe('typescript');
		expect(languageForPath('a.mts')).toBe('typescript');
		expect(languageForPath('a.cts')).toBe('typescript');
		expect(languageForPath('a.js')).toBe('javascript');
		expect(languageForPath('a.mjs')).toBe('javascript');
		expect(languageForPath('a.cjs')).toBe('javascript');
	});

	it('maps common configuration and systems languages', () => {
		expect(languageForPath('Cargo.toml')).toBe('toml');
		expect(languageForPath('src/main.rs')).toBe('rust');
		expect(languageForPath('cmd/main.go')).toBe('go');
		expect(languageForPath('app.py')).toBe('python');
		expect(languageForPath('config.yaml')).toBe('yaml');
		expect(languageForPath('config.yml')).toBe('yaml');
		expect(languageForPath('README.md')).toBe('markdown');
		expect(languageForPath('index.html')).toBe('html');
		expect(languageForPath('styles.scss')).toBe('scss');
		expect(languageForPath('main.c')).toBe('c');
		expect(languageForPath('main.cpp')).toBe('cpp');
		expect(languageForPath('Program.cs')).toBe('csharp');
		expect(languageForPath('Main.java')).toBe('java');
		expect(languageForPath('script.sh')).toBe('shell');
		expect(languageForPath('schema.proto')).toBe('proto');
		expect(languageForPath('infra/main.tf')).toBe('hcl');
	});

	it('matches filenames without a usable extension, case-insensitively', () => {
		expect(languageForPath('Dockerfile')).toBe('dockerfile');
		expect(languageForPath('docker/Containerfile')).toBe('dockerfile');
		expect(languageForPath('Makefile')).toBe('makefile');
		expect(languageForPath('CMakeLists.txt')).toBe('cmake');
		expect(languageForPath('/repo/sub/MAKEFILE')).toBe('makefile');
		expect(languageForPath('.bashrc')).toBe('shell');
	});

	it('falls back to plaintext for unknown or extensionless files', () => {
		expect(languageForPath('LICENSE')).toBe('plaintext');
		expect(languageForPath('data.unknown')).toBe('plaintext');
		expect(languageForPath('')).toBe('plaintext');
	});
});
