# Changelog

## 1.0.8

- Gmail and Google Calendar in Options > Connections: one sign-in for both, with a free key of your own from Google,
  and only for reading. Unread emails and today's events are part of the briefing, and an important email is told
  when it comes in.
- "Any updates?", "what's new" and "catch me up" give the briefing too.

## 1.0.7

- macOS: updates keep the permissions. The app is now signed with the project's own certificate, so macOS sees every
  version as the same app. Allow the permissions one last time after this update.
- Updates keep all settings. One value that cannot be read no longer resets the others.

## 1.0.6

- Talk over him: he stops, listens, and adds what you said to what he is doing. If it was only a noise, he goes on.
- Faster: the connection to ChatGPT stays open, plain questions go without a picture of the screen, and there is less
  waiting between steps.
- A clean main screen: the hologram and one button. Its light shows whether he listens, thinks, works or speaks.
- A pointer of his own shows where he goes and what he clicks.
- A new version shows itself in a pop-up. He looks for one at the start and every half hour (can be switched off).
- A dry sense of humour, and only a greeting when no calendar or task list is connected.

## 1.0.5

- Permissions on a Mac after an update: "Allow" now clears the entry of the version before, which looked switched on
  but did not count. A "Restart now" button next to it.

## 1.0.4

- Does the whole request: saying "I will open it" no longer counts as done, every part is checked before finishing,
  and a last step that changed nothing is looked at again.
- Remembers the last requests (20 minutes, in memory only), so "now the other one" is understood.
- Acts sooner: ChatGPT is asked to think briefly, pauses between steps are shorter, and nothing is announced first.
- A touch of the mouse no longer ends a task: it waits until you let go and goes on. Escape twice still stops it.
- "Full control" (Settings, Control and safety): no questions before closing windows or unreadable buttons.

## 1.0.3

- Updates install from inside the app: Settings, ChatGPT and updates, "Update to ...". The download is checked, the
  app opens again by itself, and the version before comes back if the new one does not start.
- "Check for updates" button, and a look every six hours while the app runs (can be switched off).
- The voice has no room, echo or reverberation any more. It is close, even and exact.

## 1.0.2

- A calmer, slightly deeper and more natural voice, with a smooth room around it instead of the small metal can.

## 1.0.1

- "Learn my voice" (Settings, Names and voice): read four sentences and ask without saying the name. Other people
  still need the name. The voice print stays on the computer and can be deleted. A 28 MB download the first time.
- Notices when you stop talking, not when the room goes quiet: music or a television no longer holds up the answer.
- Starts to work out what you said while you pause, so a finished request is acted on sooner. After "and ..." or
  "tapos ..." it waits for the rest.
- Starts to answer while ChatGPT is still writing, and shows the words as they come.
- Prepares the next sentence while the one before is heard, so there is no gap between them.
- Smoother hologram: it is drawn at the full rate of the screen while anything changes, reacts to a voice at once,
  and new words fade in.
- New privacy notice and terms (2026-12-27).

## 1.0.0

First version of Assistant JV, built on Veilrig 0.2.3. For Mac and Windows.

- Wakes up to its name, understands speech on the computer itself, and speaks back.
- Sees the screen and uses the mouse and keyboard when asked. It is made to ask before risky actions.
- Signs in with the person's own ChatGPT account.
- Connects to services the person adds (MCP) and tells about the day.
- Remembers what it is told to remember, on the computer.
- Terms, privacy notice and disclaimer, shown before anything starts.
- Installers: a disk image for Mac and an installer for Windows.

Known limits: new, and little tested on real computers. The installers are not signed unless the release notes say
so.

## Before Assistant JV

The history of the code up to Veilrig 0.2.3 is in the
[Veilrig changelog](https://github.com/Samad126/veilrig/blob/main/CHANGELOG.md).
