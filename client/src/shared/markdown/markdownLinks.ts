import type { InjectionKey } from 'vue'

/** Handles a click on a rendered Markdown link; return true to consume it in the app, false to let the browser open it. */
export type MarkdownLinkHandler = (href: string, basePath?: string) => boolean
export const MarkdownLinkHandlerKey: InjectionKey<MarkdownLinkHandler> = Symbol('markdownLinkHandler')
