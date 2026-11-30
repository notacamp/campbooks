## ADDED Requirements

### Requirement: What an AI agent may change in conversations
An operation an MCP agent invokes (campbooks-cloud#426) SHALL leave the
member's own work alone. A draft SHALL record whether an AI agent wrote it;
the member's own save SHALL make it theirs. From an MCP agent,
`conversations.delete_draft` SHALL discard only a draft an agent wrote,
else 409 `draft_not_the_agents`, and `conversations.remove_rule` SHALL
remove only a rule still proposed and never with `restore`, else 409
`rule_agent_proposals_only`. A verdict on a need that is not the member's
own request (the assistant, an automation or an MCP agent) SHALL change the
need but file no correction, so the labelled examples hold only what
members said themselves. Spam reports reach no agent (their operations opt
no agent in).

#### Scenario: An agent discards Sam's draft
- **WHEN** an MCP agent calls `conversations.delete_draft` on a draft Sam wrote, or one an agent wrote that Sam saved since
- **THEN** the answer is 409 `draft_not_the_agents` and the draft stays, while a draft the agent wrote is discarded

#### Scenario: An agent removes Sam's rule
- **WHEN** an MCP agent calls `conversations.remove_rule` on Sam's kept rule, or on a proposal with `restore=true`
- **THEN** the answer is 409 `rule_agent_proposals_only` and nothing changes, while a proposal without `restore` is removed

#### Scenario: An agent says Not needed
- **WHEN** an MCP agent or the assistant resolves Sam's need as not needed
- **THEN** the need clears and no correction is stored; Sam's own Not needed stores one
