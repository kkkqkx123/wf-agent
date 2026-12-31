import type { languages as MonacoLanguagesNS } from 'monaco-editor';
import {
	conf as javascriptConf,
	language as javascriptLanguage,
} from 'monaco-editor/esm/vs/basic-languages/javascript/javascript.js';
import {
	conf as typescriptConf,
	language as typescriptLanguage,
} from 'monaco-editor/esm/vs/basic-languages/typescript/typescript.js';

/**
 * Custom Monaco language registrations for ids that are produced by
 * the IDE's path-to-language mapping but missing from Monaco's
 * bundled basic-languages (toml, svelte, vue, makefile, cmake), plus
 * the JSX/TSX ids the LSP protocol expects for React files. The
 * React ids reuse Monaco's own TypeScript/JavaScript Monarch
 * grammars so highlighting matches the plain .ts/.js experience.
 */

type Monaco = typeof import('monaco-editor');
type MonarchLanguage = MonacoLanguagesNS.IMonarchLanguage;
type LanguageConfiguration = MonacoLanguagesNS.LanguageConfiguration;

interface CustomLanguage {
	id: string;
	configuration: LanguageConfiguration;
	language: MonarchLanguage;
}

const TOML: CustomLanguage = {
	id: 'toml',
	configuration: {
		comments: { lineComment: '#' },
		brackets: [
			['[', ']'],
			['{', '}'],
		],
		autoClosingPairs: [
			{ open: '[', close: ']' },
			{ open: '{', close: '}' },
			{ open: '"', close: '"', notIn: ['string'] },
			{ open: "'", close: "'", notIn: ['string'] },
		],
		surroundingPairs: [
			{ open: '[', close: ']' },
			{ open: '{', close: '}' },
			{ open: '"', close: '"' },
			{ open: "'", close: "'" },
		],
	},
	language: {
		tokenizer: {
			root: [
				[/#.*$/, 'comment'],
				[/^\s*\[\[?[^\]]+\]\]?/, 'keyword'],
				[/^\s*[A-Za-z0-9_.-]+(?=\s*=)/, 'variable'],
				[/=/, 'operator'],
				[/"/, 'string', '@doubleString'],
				[/'/, 'string', '@singleString'],
				[/\b(?:true|false)\b/, 'keyword'],
				[
					/\b\d{4}-\d{2}-\d{2}(?:[Tt ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[Zz]|[+-]\d{2}:\d{2})?)?\b/,
					'number',
				],
				[/\b(?:0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+)\b/, 'number'],
				[/\b\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?\b/, 'number'],
				[/[[\]{}.,]/, 'delimiter'],
			],
			doubleString: [
				[/[^\\"]+/, 'string'],
				[/\\./, 'string.escape'],
				[/"/, 'string', '@pop'],
			],
			singleString: [
				[/[^']+/, 'string'],
				[/'/, 'string', '@pop'],
			],
		},
	},
};

const MARKUP_CONFIGURATION: LanguageConfiguration = {
	comments: { blockComment: ['<!--', '-->'] },
	brackets: [
		['{', '}'],
		['[', ']'],
		['(', ')'],
		['<', '>'],
	],
	autoClosingPairs: [
		{ open: '{', close: '}' },
		{ open: '[', close: ']' },
		{ open: '(', close: ')' },
		{ open: '"', close: '"' },
		{ open: "'", close: "'" },
		{ open: '`', close: '`' },
	],
	surroundingPairs: [
		{ open: '{', close: '}' },
		{ open: '[', close: ']' },
		{ open: '(', close: ')' },
		{ open: '"', close: '"' },
		{ open: "'", close: "'" },
		{ open: '`', close: '`' },
	],
};

function markupLanguage(id: string, interpolation: RegExp): CustomLanguage {
	return {
		id,
		configuration: MARKUP_CONFIGURATION,
		language: {
			tokenizer: {
				root: [
					[/<!--/, 'comment', '@htmlComment'],
					[/<script(\s[^>]*)?>/, 'tag', '@script'],
					[/<style(\s[^>]*)?>/, 'tag', '@style'],
					[/<\/?[A-Za-z][\w:.-]*/, 'tag'],
					[/\/?>/, 'tag'],
					[/[A-Za-z_:][\w:.-]*(?=\s*=)/, 'attribute.name'],
					[/"[^"]*"|'[^']*'/, 'attribute.value'],
					[interpolation, 'delimiter.bracket'],
				],
				script: [
					[/<\/script>/, 'tag', '@pop'],
					[/\/\/.*$/, 'comment'],
					[/\/\*/, 'comment', '@blockComment'],
					[/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`/, 'string'],
					[
						/\b(?:const|let|var|function|class|interface|type|import|export|from|default|return|if|else|for|while|do|switch|case|break|continue|new|this|super|extends|implements|async|await|yield|try|catch|finally|throw|typeof|instanceof|in|of|as|public|private|protected|readonly|static|true|false|null|undefined)\b/,
						'keyword',
					],
					[/\b\d+(?:\.\d+)?\b/, 'number'],
					[/[A-Za-z_$][\w$]*(?=\s*\()/, 'entity.name.function'],
					[/[A-Za-z_$][\w$]*/, 'identifier'],
				],
				style: [
					[/<\/style>/, 'tag', '@pop'],
					[/\/\*/, 'comment', '@blockComment'],
					[/\/\/.*$/, 'comment'],
					[/[.#]?[A-Za-z-][\w-]*(?=\s*\{)/, 'type'],
					[/[A-Za-z-]+(?=\s*:)/, 'attribute.name'],
					[/#[0-9a-fA-F]{3,8}\b/, 'number'],
					[/\b\d+(?:\.\d+)?(?:px|em|rem|%|vh|vw|s|ms|deg)?\b/, 'number'],
					[/"[^"]*"|'[^']*'/, 'string'],
					[/[{}();:,]/, 'delimiter'],
					[/[A-Za-z-]+/, 'attribute.value'],
				],
				htmlComment: [
					[/-->/, 'comment', '@pop'],
					[/./, 'comment'],
				],
				blockComment: [
					[/\*\//, 'comment', '@pop'],
					[/./, 'comment'],
				],
			},
		},
	};
}

const SVELTE = markupLanguage('svelte', /\{[^{}]*\}/);
const VUE = markupLanguage('vue', /\{\{[^{}]*\}\}/);

const MAKEFILE: CustomLanguage = {
	id: 'makefile',
	configuration: {
		comments: { lineComment: '#' },
		autoClosingPairs: [
			{ open: '(', close: ')' },
			{ open: '{', close: '}' },
			{ open: '"', close: '"' },
			{ open: "'", close: "'" },
		],
		surroundingPairs: [
			{ open: '(', close: ')' },
			{ open: '{', close: '}' },
			{ open: '"', close: '"' },
			{ open: "'", close: "'" },
		],
	},
	language: {
		tokenizer: {
			root: [
				[/#.*$/, 'comment'],
				[/^\t.*$/, 'variable'],
				[
					/^(?:include|-include|sinclude|ifeq|ifneq|ifdef|ifndef|else|endif|define|endef|export|unexport|override|vpath|\.PHONY|\.DEFAULT|\.PRECIOUS|\.SUFFIXES)\b/,
					'keyword',
				],
				[/^[A-Za-z0-9_.\-/%]+(?=\s*[:+?]?=)/, 'variable'],
				[/^[A-Za-z0-9_.\-/%]+(?=\s*:(?!=))/, 'type'],
				[/\$[({][^)}]*[)}]/, 'variable'],
				[/\$\w/, 'variable'],
				[/"/, 'string', '@doubleString'],
				[/'/, 'string', '@singleString'],
				[/:=|::=|\+=|\?=|!=|=/, 'operator'],
			],
			doubleString: [
				[/[^\\"]+/, 'string'],
				[/\\./, 'string.escape'],
				[/"/, 'string', '@pop'],
			],
			singleString: [
				[/[^']+/, 'string'],
				[/'/, 'string', '@pop'],
			],
		},
	},
};

const CMAKE: CustomLanguage = {
	id: 'cmake',
	configuration: {
		comments: { lineComment: '#' },
		brackets: [['(', ')']],
		autoClosingPairs: [
			{ open: '(', close: ')' },
			{ open: '"', close: '"' },
		],
		surroundingPairs: [
			{ open: '(', close: ')' },
			{ open: '"', close: '"' },
		],
	},
	language: {
		tokenizer: {
			root: [
				[/#.*$/, 'comment'],
				[/[A-Za-z_][A-Za-z0-9_]*(?=\s*\()/, 'keyword'],
				[/\$\{[^}]*\}/, 'variable'],
				[/"/, 'string', '@doubleString'],
				[/\b\d+(?:\.\d+)?\b/, 'number'],
				[/[()]/, 'delimiter'],
			],
			doubleString: [
				[/[^\\"]+/, 'string'],
				[/\\./, 'string.escape'],
				[/"/, 'string', '@pop'],
			],
		},
	},
};

const CUSTOM_LANGUAGES: ReadonlyArray<CustomLanguage> = [TOML, SVELTE, VUE, MAKEFILE, CMAKE];

const registered = new WeakSet<object>();

/** Register the custom grammars once per Monaco runtime. */
export function ensureCustomLanguages(monaco: Monaco): void {
	if (registered.has(monaco)) return;
	registered.add(monaco);
	const { languages } = monaco;
	const existing = new Set(languages.getLanguages().map((language) => language.id));
	const register = (
		id: string,
		configuration: LanguageConfiguration,
		language: MonarchLanguage,
	) => {
		if (existing.has(id)) return;
		languages.register({ id });
		languages.setLanguageConfiguration(id, configuration);
		languages.setMonarchTokensProvider(id, language);
	};
	for (const entry of CUSTOM_LANGUAGES) {
		register(entry.id, entry.configuration, entry.language);
	}
	register('typescriptreact', typescriptConf, typescriptLanguage);
	register('javascriptreact', javascriptConf, javascriptLanguage);
}
