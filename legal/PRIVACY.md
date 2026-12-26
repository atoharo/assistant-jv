# Privacy

Version 2026-12-26.

## In short

- We, the people who make Assistant JV, **do not receive your data**. The app has no server of ours, no
  account with us, no ads and no tracking.
- The microphone is on while the app runs and is not muted. Speech is turned into text on your computer.
  The sound is not saved and not sent.
- When you ask for something, the text of your request and pictures of your screen **are sent to OpenAI**,
  through your own ChatGPT account.
- If you connect services, such as a calendar, the app reads them when it starts and about every ten
  minutes, to tell you about your day. What it reads can also be sent to OpenAI.
- What the app remembers stays in a folder on your computer, and you can delete it.

## Each kind of data: where it is, who gets it, why, and for how long

### Sound from the microphone

- Where: only in the computer's working memory. Not saved.
- Who receives it: nobody.
- Why: to hear the app's name and your request.
- How long: dropped after it is turned into text.

### Speech that is not for the app, as text

- Where: only in the computer's working memory. Not saved.
- Who receives it: nobody, unless the app takes it for a request by mistake.
- Why: to notice the app's name.
- How long: dropped right away.

### Your requests and the conversation about them

- Where: in working memory. A short note of what was done goes to the activity list.
- Who receives it: OpenAI.
- Why: to understand and do what you ask.
- How long: here, while it is needed. For the copy at OpenAI, see "OpenAI" below.

### Pictures of your screen, and names of windows and buttons

- Where: in working memory while a task runs. Not saved.
- Who receives it: OpenAI. Everything visible on the screen can be in the picture.
- Why: to see where to click and what to read.
- How long: here, while the task runs. For the copy at OpenAI, see "OpenAI" below.

### Your sign-in

- Where: a private file on your computer, with your name, email address and access tokens from OpenAI, and a
  random number that stands for this installation.
- Who receives it: OpenAI, to know it is you.
- Why: to use your ChatGPT plan.
- How long: signing out deletes the access tokens. Your name, email address and the random number stay, so that
  you can sign in again, until you choose "Delete my data".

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

- Where: their addresses, the access they gave the app, and a short list of reminders already given (kept for about
  90 days), in private files on your computer.
- Who receives it: the service gets the app's requests. What it answers can be sent to OpenAI.
- Why: to read or do things there for you, and to tell you about your day.
- How long: until you remove the connection. The service has its own rules.

### Downloads and the update check

- Who receives it: GitHub and Hugging Face see your internet address, as with any download. The update check
  also tells GitHub the version of the app.
- Why: to get the speech and voice models, and to tell you about a new version. You can turn the update check off.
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
- **Sign-in:** choose Sign out in Settings.
- **Everything on this computer, speech models included:** choose "Delete my data" in Settings. Removing the app
  itself does not delete its folder. You can also delete the folder yourself. On a Mac it is
  `~/Library/Application Support/assistant-jv`, and on Windows `%APPDATA%\assistant-jv`.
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
