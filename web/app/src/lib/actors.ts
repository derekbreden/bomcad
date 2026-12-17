/** Who did something: a person, or a person's agent acting with their grant. The server records an agent's work under `agent:<person's id>` and the name `<person's name> (Agent)`. */

const AGENT_PREFIX = "agent:";

/** The person an agent acted for, when `id` is an agent's. */
export function agentOf(id: string): string | undefined {
  return id.startsWith(AGENT_PREFIX) ? id.slice(AGENT_PREFIX.length) : undefined;
}

/** How a person's name reads on what their agent did. */
export function asAgent(name: string): string {
  return `${name} (Agent)`;
}

/** The name for `id`, given how a person is named: theirs, or theirs marked as their agent's. */
export function actorName(id: string, personName: (personId: string) => string | undefined): string | undefined {
  const person = agentOf(id);
  if (person === undefined) return personName(id);
  const name = personName(person);
  return name ? asAgent(name) : undefined;
}
