export interface VerificationDecisionInput {
  mutated: boolean;
  testsAlreadyRan: boolean;
  hasRunner: boolean;
  attemptsUsed: number;
  iteration: number;
  maxIterations: number;
}

/** One forced test run when a turn edited files and budget remains. */
export function shouldRunVerification(
  input: VerificationDecisionInput,
): boolean {
  return (
    input.mutated &&
    !input.testsAlreadyRan &&
    input.hasRunner &&
    input.attemptsUsed < 1 &&
    input.iteration + 1 < input.maxIterations
  );
}
