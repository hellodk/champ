import { render } from "preact";

export interface ProviderMetrics {
  totalRequests: number;
  totalTokensIn: number;
  totalTokensOut: number;
  averageLatency: number;
  totalFailures: number;
}

export interface SessionTokenState {
  sessionInputTokens: number;
  sessionOutputTokens: number;
  estimatedCostUsd: number;
}

function MetricsFooter({ text }: { text: string }): JSX.Element {
  return <div class="metrics-footer">{text}</div>;
}

function SessionTokenCounter({
  text,
  hidden,
}: {
  text: string;
  hidden: boolean;
}): JSX.Element {
  return (
    <div class="session-token-counter" hidden={hidden ? true : undefined}>
      {text}
    </div>
  );
}

export interface MetricsFooterHandle {
  update: (m: ProviderMetrics | null | undefined) => void;
}

export function mountMetricsFooter(
  container: HTMLElement,
): MetricsFooterHandle {
  const model = { text: "" };
  const paint = () => {
    render(<MetricsFooter text={model.text} />, container);
  };
  paint();
  return {
    update(m) {
      if (!m || m.totalRequests === 0) {
        model.text = "";
      } else {
        const tokensIn = m.totalTokensIn.toLocaleString();
        const tokensOut = m.totalTokensOut.toLocaleString();
        model.text = `${m.totalRequests} req · ${tokensIn} in · ${tokensOut} out · ${m.averageLatency}ms avg${
          m.totalFailures > 0 ? ` · ${m.totalFailures} err` : ""
        }`;
      }
      paint();
    },
  };
}

export interface SessionTokenCounterHandle {
  update: (state: SessionTokenState) => void;
}

export function mountSessionTokenCounter(
  container: HTMLElement,
): SessionTokenCounterHandle {
  const model = { text: "", hidden: true };
  const paint = () => {
    render(
      <SessionTokenCounter text={model.text} hidden={model.hidden} />,
      container,
    );
  };
  paint();
  return {
    update(state) {
      const { sessionInputTokens, sessionOutputTokens, estimatedCostUsd } =
        state;
      if (sessionInputTokens === 0 && sessionOutputTokens === 0) {
        model.hidden = true;
        model.text = "";
      } else {
        model.hidden = false;
        const total = sessionInputTokens + sessionOutputTokens;
        const costStr =
          estimatedCostUsd > 0 ? ` | ~$${estimatedCostUsd.toFixed(4)}` : "";
        model.text = `${total.toLocaleString()} tokens${costStr}`;
      }
      paint();
    },
  };
}
