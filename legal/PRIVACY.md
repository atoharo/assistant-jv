# Privacy

Version 2026-12-27.2.

## In short

- We, the people who make Assistant JV, **do not receive your data**. The app has no server of ours, no
  account with us, no ads and no tracking.
- The microphone is on while the app runs and is not muted. Speech is turned into text on your computer.
  The sound is not saved and not sent.
- When you ask for something, the text of your request and pictures of your screen **are sent to OpenAI**,
  through your own ChatGPT account. Copied text and the titles of open windows can be sent too.
- If you connect services, such as a calendar, the app reads them when it starts and about every ten
  minutes, to tell you about your day. What it reads can also be sent to OpenAI.
- What the app remembers stays in a folder on your computer, and you can delete it.

## Each kind of data: where it is, who gets it, why, and for how long

### Sound from the microphone

- Where: only in the computer's working memory. Not saved.
- Who receives it: nobody.
- Why: to hear the app's name and your request.
- How long: dropped after it is turned into text.

### Your voice print, only if you choose "Learn my voice"

- What: a list of numbers worked out from four sentences you read aloud, to tell your voice from others. In some
  countries the law calls this biometric data. The recording of the sentences is not kept.
- Where: a private file on your computer. The comparing is done on your computer too.
- Who receives it: nobody.
- Why: so that you do not have to say the app's name. It is a convenience, not a lock: a similar voice or a
  recording of you can pass.
- How long: until you choose "Forget my voice" in Settings, or "Delete my data".
- Learn only your own voice, or that of someone who has agreed.

### Speech that is not for the app, as text

- Where: only in the computer's working memory. Not saved.
- Who receives it: nobody, unless the app takes it for a request. Then it is sent to OpenAI like any request.
- When that can happen: the app can mishear its name. Also, for about 8 seconds after it has spoken or finished
  something, **it listens without its name**, so that you can go on talking. In that time, it takes what it hears
  for a request if it sounds like one, whoever says it. If you let the app learn your voice, it also takes what
  **you** say for a request without its name whenever it sounds like a request or a question, even when you say it
  to someone else or on a call. When it has asked you something, it takes whatever you say within about 30 seconds
  for the answer. While it talks, it goes quiet when somebody talks over it, turns what they say into text, and
  takes that for a request if it sounds like one. While it talks or works on something, it takes **anything** the
  voice it has learned says for an addition to that, even if it is said to someone else. Mute the microphone for
  such talks, or switch this off in Settings.
- Why: to notice the app's name, and to let you answer without repeating it.
- How long: dropped right away when it is not taken for a request.

### The connection to OpenAI

- When somebody near the microphone starts to talk, or you ask for something, the app opens its connection to
  OpenAI, so that an answer comes sooner.
- Who receives it: OpenAI sees your internet address and the time. No sound, words or pictures are sent for this.
  If your sign-in is about to run out, it is renewed at the same moment.
- When: only while you are signed in, and at most every half minute.

### Your requests and the conversation about them

- Where: in working memory. A short note of what was done goes to the activity list.
- Who receives it: OpenAI. If the app opens a web address for you, that website receives what is in the address,
  such as the words of a search.
- Why: to understand and do what you ask.
- How long: here, up to 20 minutes, so that the app understands a follow-up such as "now the other one"; the last
  requests and their results are sent along with a new one. Quitting the app ends that. For the copy at OpenAI, see
  "OpenAI" below.

### Pictures of your screen, and names of windows and buttons

- Where: in working memory while a task runs. Not saved.
- Who receives it: OpenAI. Everything visible on the screen can be in the picture.
- When: with your request, unless it is plainly a question or small talk, and after each step. ChatGPT can also ask
  for a picture when it needs one.
- Why: to see where to click and what to read.
- How long: here, while the task runs. For the copy at OpenAI, see "OpenAI" below.

### Copied text and titles of open windows

- Where: in working memory while a task runs. Not saved.
- Who receives it: OpenAI, when the app reads them for a task. It can read the text you copied last (the
  clipboard) and the titles of the windows that are open. A title can hold the name of a document, a person or a
  web page.
- Why: to copy and paste for you, and to find the right window.
- How long: here, while the task runs. For the copy at OpenAI, see "OpenAI" below.
- What you can do: do not leave a password or another secret in the clipboard when you give the app a task.

### Your sign-in

- Where: private files on your computer. They hold your name, email address and access tokens from OpenAI, the
  number OpenAI gave this app for you (client id), the number of your OpenAI account (account id), and a random
  number that stands for this installation.
- Who receives it: OpenAI, to know it is you. If you have to sign in again without having signed out, your email
  address and a signed note from OpenAI that says who you are can be part of the web address that opens in your
  browser, so that OpenAI's page can fill it in. That address can stay in your browser's history.
- Why: to use your ChatGPT plan.
- How long: signing out deletes your name, email address and access tokens here. The app then asks OpenAI to
  cancel the access; this can fail when OpenAI cannot be reached. Only the client id, the account id and the
  random number stay, so that you can sign in again, until you choose "Delete my data". If you choose to use
  another account, only the random number stays.

### Things you asked the app to remember

- Where: a private file on your computer.
- Who receives it: OpenAI, when they are used to answer you.
- Why: to help you better.
- How long: until you delete them.

### Activity list and settings

- Where: private files on your computer.
- Who receives it: we do not. Names you chose in the settings can be part of a request to OpenAI.
- Why: so that you can check what was done, and to work the way you like.
- How long: until you clear, change or delete them. The activity list keeps only the last 200 entries.

### Services and calendars you connect

- Where: in private files on your computer: their addresses, the access they gave the app, and the names and
  descriptions of the tools they offer. For Gmail and Google Calendar also the key you made at Google. The app
  also keeps a list of reminders it has given. That list holds the
  titles of the events and tasks.
- Who receives it: the service gets the app's requests, and what is in them. OpenAI gets the names and
  descriptions of the tools with your requests, and can get what the service answers.
- Gmail and Google Calendar: the app asks Google only for permission to read. When it starts, about every ten
  minutes, and when you ask about your day, it reads the sender and subject of unread emails, and your events. That
  part stays on your computer. Other emails and events are read when your request needs them, and go to OpenAI with
  it. The app does not use them for anything else, and nobody else gets them.
- Why: to read or do things there for you, to tell you about your day, and not to remind you twice.
- How long: until you remove the connection. Reminders are kept for about 90 days, or longer while a task is
  still open, also after you remove the connection. The service has its own rules.

### Damaged files

- Where: if a file with settings, notes or connections cannot be read, the app sets it aside in its folder, with
  "damaged" in its name, and starts a new one with what could be read. It also keeps one spare copy of your
  settings, so that they are not lost.
- Who receives it: nobody.
- Why: so that what was in it is not lost.
- How long: until you choose "Delete my data" or delete the file yourself. It can still hold what the old file
  held, such as notes or access to a service.

### Downloads and the update check

- Who receives it: GitHub and Hugging Face see your internet address, as with any download. The update check
  also tells GitHub the version of the app.
- Why: to get the speech and voice models, and to tell you about a new version and, when you choose "Update",
  to download it. You can turn the update check off.
- How long: the models stay on your computer until you delete them. GitHub and Hugging Face have their own rules.

The app is not meant to write what you said, pictures of your screen or access tokens to its logs.

## OpenAI

What the app sends to OpenAI is handled by OpenAI, not by us.

- Its privacy policy applies: https://openai.com/policies/privacy-policy/ (people in the European Economic
  Area, Switzerland and the United Kingdom have their own version there).
- That policy says OpenAI may use what you send to improve its models, and that you can turn this off. In
  ChatGPT the setting is under Settings > Data Controls. OpenAI's pages did not clearly say, when we checked
  in December 2026, whether that setting covers requests from other apps. If this matters to you, ask OpenAI
  before you show the app anything sensitive.
- The app asks OpenAI not to store the answers for later use (`store: false`). OpenAI may still keep data for
  safety or legal reasons, as its policy explains.
- Signing in does not give the app your ChatGPT conversations.
- To cut the app off from your account, sign out in the app, then also disconnect it in ChatGPT:
  Settings > Security and login > Sign in with ChatGPT.

## Other people

Two things can touch the privacy of people who never agreed to these terms.

**Voices near your microphone.** The app hears everyone in the room, and in calls played through your
speakers. It does not save the sound, but it does turn speech into text for a moment. In many places,
listening to or recording a private conversation in secret is a crime. In the Philippines, the Anti-Wiretapping
Act (Republic Act 4200) forbids using a device to secretly overhear or record a private conversation without
permission from everyone in it. So: tell people, get their consent, and mute the app when in doubt.

**Information on your screen.** If clients' or other people's information is visible while a task runs, it can
be sent to OpenAI. If you use the app for work, you may be the one the law holds responsible for that
information. Before you do:

- get the consent or other legal ground you need, and check your contracts;
- close windows that are not needed;
- add private apps to the blocked list in Settings. Blocked windows are blacked out in the pictures and the
  app does not use them. The list works by window title, so **it can miss one**: do not rely on it alone.

## How to see, correct and delete your data

- **Memory and activity:** look at them, and delete one or all, in the app.
- **Sign-in:** choose Sign out in Settings. "Your sign-in" above says what stays.
- **Everything on this computer, speech models included:** choose "Delete my data" in Settings. The app also
  tries to tell OpenAI and the connected services that its access is over. If one cannot be reached, end the
  access there yourself. Removing the app itself does not delete its folder. You can also delete the folder
  yourself. On a Mac it is `~/Library/Application Support/assistant-jv`, and on Windows
  `%LOCALAPPDATA%\assistant-jv`.
- **At OpenAI or a connected service:** use that service's own privacy settings, or write to it.

## Security

The files are readable by your user account on the computer, and are not separately encrypted. Anyone who can
use your account can read them. Lock your computer, and turn on disk encryption (FileVault or BitLocker).
Nothing connected to the internet is perfectly safe.

## Your rights

Privacy laws give people rights over their data. In general terms:

- **Philippines, Data Privacy Act of 2012 (Republic Act 10173):** to be informed, to see your data, to object,
  to correct it, to have it blocked or removed, to receive a copy you can reuse, and to be compensated for
  damage. The National Privacy Commission handles complaints: https://privacy.gov.ph/
- **European Economic Area and United Kingdom (GDPR and UK GDPR):** to see, correct, delete, restrict, move and
  object to the use of your data, and to complain to your data protection authority.
- **California (CCPA):** to know, correct and delete your data, to opt out of its sale or sharing, and not to be
  treated worse for asking.

To be honest about it: we hold none of the data in the lists above, so we have nothing to show, correct,
delete or sell. You use most of these rights yourself, in the app, or with OpenAI and the services you connect.
Some of these laws do not cover purely personal or household use, and some apply only to larger businesses.

What we can see is what you put on GitHub yourself, such as an issue, and counts of downloads. Do not put
private information in an issue. If you did, edit or delete it, or ask us to.

## Children

The app is not for children under 13. See TERMS.md for the age rules.

## Changes and contact

If this text changes in a way that matters, the app asks you to accept it again. Questions:
`https://github.com/atoharo/assistant-jv/issues` (public). For something private, use "Report a vulnerability"
on the Security page of the repository.
