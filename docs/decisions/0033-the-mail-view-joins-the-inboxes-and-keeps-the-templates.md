# 33. The mail view joins the inboxes and keeps the templates

- Status: accepted
- Date: 2027-01-02

## Context

People with several accounts want to read their new mail in one list, and people who often write the same want
text templates ([#279](https://github.com/dockpost/dockpost/issues/279)).

`mail.store` answers for one account at a time, and the ID of a message or a conversation is only unique within
its account. An add-on can keep up to 1 MiB in its own storage on the device. Nothing lets an add-on reach into a
message that is being written; the form for that belongs to the mail view.

## Decision

### Both live in the mail view alone

The contracts stay as they are. The view asks for each inbox and puts the lists together: the newest messages of
all accounts are among the newest of each. The lists come from the device, so this waits for no server.

A method of the core for several accounts would save a few calls, but every other mail view would have to wait for
it too. It can still come if the list ever gets slow.

### "All inboxes" is a folder that exists only in the view

- It shows above the accounts once two of them have an inbox. With one account nothing changes.
- Each row names its account. Conversations are joined within an account, never across accounts.
- An action goes to each message's own account and its own folders: archiving messages of two accounts puts each
  into the archive of its account, and one Undo brings all of them back. If one account refuses, the others are
  done, and the list shows what is true.
- Moving to a chosen folder is offered only while all picked messages are from one account.
- An answer is sent from the account that got the message. A new message starts with the first account, as it can
  be changed in the form.
- Mail starts there if that is where it was last left. Otherwise it starts in the first inbox, as before.

Only inboxes are joined. Drafts, sent mail and the user's own folders stay with their account.

### Templates are formatted text under a name

- "Templates" in the form lists them. Choosing one puts it in at the cursor; "Save as template" keeps the text of
  the message, without the signature and the quoted original.
- The subject goes along, and is filled in only if the message has none yet. Addressees and files do not.
- They are kept in the add-on's storage, so they stay on this device and go when the add-on is removed.

### Left out

Fields that fill themselves in, templates from other add-ons, and templates on several devices, which belong to
the sync between devices ([#206](https://github.com/dockpost/dockpost/issues/206)).

## Consequences

- It needs no new permission and no new version of the app: it can reach users as an update of the mail add-on.
- Everywhere in the view, a message has to be known by its account and its ID together.
- The view asks once per account for each page of the joined list.
- Removing the mail add-on also removes the templates.
