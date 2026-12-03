# Provider terms

Read 2026-10-26. The builder runs the provider's own agent with the person's own sign-in; it never holds or forwards their subscription credentials.

| Provider | Source | Allows | Does not allow |
|---|---|---|---|
| Anthropic | code.claude.com/docs/en/legal-and-compliance | an end user signing in to the unmodified Claude Code binary with their own subscription, including where a platform hosts it; products running Claude Code fall under the Commercial Terms | a developer collecting, storing or intermediating Claude.ai credentials, or routing requests through Free, Pro or Max credentials; Agent SDK products use API keys |
| OpenAI | developers.openai.com/siwc/token-sharing-open-source | Sign in with ChatGPT for open-source and locally hosted apps, each app registering its own client; plan-paid requests through the Codex app-server; headless sign-in by Codex device code (beta, enabled in ChatGPT security settings) | paid or hosted apps without the interest form; hosted tools in the preview |

So the builder:

- bundles the unmodified Claude Code CLI and the Codex app-server, and the person signs in through each tool's own sign-in;
- signs in to ChatGPT through Codex's own device-code sign-in, and passes a Sign in with ChatGPT client id of its own to Codex only once one is registered;
- offers an API key as the third option, billed per token;
- stores no subscription token of its own and sends no request as if it were another client.
