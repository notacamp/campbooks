## ADDED Requirements

### Requirement: What needs you, from the terminal
`campbooks home` SHALL list the person's open Home items in Home's order,
grouped under Now, Today, This week and Whenever. Each item SHALL be printed
with its reason (Reply, Decide, Do, Pay, Nudge, Review, Worth a look) and its
record: for a conversation, the latest sender and the subject; for a task,
its title; and its due day or band rule when it has one. It SHALL read the
records in batches of at most 100 ids, leave out any record it may not see,
and pass the local UTC offset. `--json` SHALL print the items with their
records joined.

#### Scenario: A morning
- **WHEN** a person with one overdue reply and two tasks due today runs `campbooks home`
- **THEN** the overdue reply is under Now with its sender and subject, and the two tasks are under Today with their titles

### Requirement: The inbox and tasks
`campbooks inbox` SHALL list the inbox's conversations newest first, with
the sender, subject, age, an unread mark and Scout's open need, filtered by
`--stream`, `--unread` and `--limit` (default 20). `campbooks tasks` SHALL
list the person's open tasks, overdue first, filtered by `--overdue`,
`--due` and `--undated`.

#### Scenario: Unread only
- **WHEN** a person runs `campbooks inbox --unread --limit 5`
- **THEN** at most five conversations are shown, each with unread messages

### Requirement: A day's agenda
`campbooks today`, `campbooks tomorrow` and `campbooks day <YYYY-MM-DD>`
SHALL print that day, local to the person's machine. They SHALL list its
events in time order (all-day first), the tasks due or planned that day,
and the Home items that need an answer that day. Each section SHALL say
"nothing" when empty.

#### Scenario: Tomorrow
- **WHEN** a person has a 09:30 meeting and a task due tomorrow, and runs `campbooks tomorrow`
- **THEN** the meeting is listed with its time and place, then the task
