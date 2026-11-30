## ADDED Requirements

### Requirement: One verifier per resource
A verifier of the in-process issuer SHALL accept one audience only. The
kernel SHALL be able to derive, from the API's verifier, a verifier for
another resource of the same issuer (the MCP server's, `<origin>/mcp`) that
applies every other check unchanged (signing keys, issuer, the `at+jwt`
header, leeway, revocation) and accepts that audience only. The API SHALL
keep verifying `<origin>/api` only.

#### Scenario: A token for the MCP server at the API
- **WHEN** a client calls the API with a valid token whose `aud` is `<origin>/mcp`
- **THEN** the response is 401 with `code` = `invalid_token`

#### Scenario: A token for the API at the MCP server's verifier
- **WHEN** the MCP server's verifier checks a valid token whose `aud` is `<origin>/api`
- **THEN** it is refused as an invalid token, and a token for `<origin>/mcp` is accepted
