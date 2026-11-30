## ADDED Requirements

### Requirement: An AI agent keeps off events other people are on
An operation an MCP agent invokes (campbooks-cloud#426) SHALL reach no
other person. From an MCP agent, `schedule.update_event`,
`schedule.delete_event` and `schedule.restore_event` SHALL refuse an event
with an attendee list (the provider gave the member an answer) or organised
by someone else, with 409 `event_has_guests`. An event an agent makes SHALL
invite no one: its input has no attendees. Answering an invitation and
adding an event to a provider calendar reach no agent (their operations opt
no agent in).

#### Scenario: An agent moves a meeting
- **WHEN** an MCP agent calls `schedule.update_event` on an event Ana was invited to, or `schedule.delete_event` or `schedule.restore_event` on one
- **THEN** the answer is 409 `event_has_guests` and nothing changes, while Ana's own event with no one else on it is changed, deleted and restored
