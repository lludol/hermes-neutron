# Sign-ins of the providers

Read this before you change what the app says about the sign-in of a provider, or how it is renewed.

- Hermes 1.1.0 watches the sign-ins of Anthropic, OpenAI Codex and Nous, and renews them itself. It only says `healthy`, `stale` or `absent`, and never when one ends. So `stale` means that renewing failed, and the app never says “soon” or a time.
- `src/sign_ins.rs` is the only place that knows them, for all chats and the window. It asks `provider.auth.status` once for each profile that is shown and each connection, which also makes Hermes watch the profile. After that, only the event `provider.auth.changed` counts. The connection of the app gets it for all profiles (`host_scoped` in `_deliver_provider_auth_event` of Hermes), so nothing is asked from time to time. Only a question that failed is asked again, three times at most.
- Events and answers can overtake each other, so what has an earlier `checked_at` is left out. After a new connection, the first answer is right in any case. An answer leaves out what Hermes doesn't have, and the default profile has no name in it.
- `probe_unreachable` means that Hermes couldn't check. It never makes a warning, and never takes one away.
- A lost connection keeps the notices, since the sign-in isn't better for it. “Check again” is disabled then. A Hermes that doesn't know the method has no notices and no error.
- One notice below the list is for one provider of one machine, with all its profiles. The words are the same everywhere: `sign_ins::title`. Its place and look are those of `notice_box`.
- What is dismissed stays so until the sign-in worked again or is gone, also after a restart: `dismissed-sign-ins.json`. That hides only the notice below the list, and not the line in a chat, which is about what the user is going to do there.
- In a chat, the line in the message box is about the provider of the next turn, and never stops the user from sending. It isn't there if the card of the failed turn has the button for the same provider: `src/chat/sign_in.rs`.
- The app never signs in and never runs the command. The command and the detail are text of Hermes: one line, with everything hidden made visible, and in no log. Each profile has its own command.
- “Check again” says what Hermes found for each profile: works again, still doesn't, couldn't be reached, or couldn't check. What Hermes says later counts more. When it works, the notices go without a message.
