import type { LoopMessage } from '#lib/types/models';

/**
 * Serialize a transcript for the clipboard from stored messages.
 *
 * The output is assembled from the data model, never from the rendered
 * tree, so windowed rendering cannot silently truncate it and no interface
 * chrome leaks into the result. Each message becomes one block: a header
 * line with the role (plus the tool name for tool messages) and the stored
 * timestamp, followed by the stored body verbatim. Image payloads stay out
 * of the text — each one contributes a marker line instead of its data
 * address.
 */
export function transcriptCopyText(messages: readonly LoopMessage[]): string {
	return messages
		.map((message) => {
			const role =
				message.role === 'tool' && message.toolName ? `tool:${message.toolName}` : message.role;
			const lines = [`[${role}] ${message.createdAt}`];
			const body = message.content.trimEnd();
			if (body) lines.push(body);
			for (const _image of message.images ?? []) lines.push('[image]');
			return lines.join('\n');
		})
		.join('\n\n');
}
