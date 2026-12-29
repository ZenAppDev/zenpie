import { useEffect, useRef, useState } from 'react';

/** Asks once for each `key`. While a new answer is on its way the last one stays, so nothing jumps. */
export function useAsked<T>(key: string, ask: () => Promise<T>) {
  const [state, setState] = useState<{ forKey?: string; answer?: T; problem?: string }>({});
  const latest = useRef(ask);
  useEffect(() => {
    latest.current = ask;
  });
  useEffect(() => {
    let old = false;
    latest.current().then(
      (answer) => !old && setState({ forKey: key, answer }),
      (err) => !old && setState({ forKey: key, problem: String(err) }),
    );
    return () => {
      old = true;
    };
  }, [key]);
  return { answer: state.answer, problem: state.problem, asking: state.forKey !== key };
}
