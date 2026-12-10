import { useState } from "react";
import { call, errorMessage } from "../api/client";
import type { SidebarAsk } from "../api/types";
import { useOrg, useQuery } from "../lib/hooks";
import { toast } from "../lib/toasts";
import { useUpdateCheck } from "../lib/update";
import { isPaired } from "../screens/settings/Phone";
import { openWeb } from "./conversation/CardLink";
import { Icon, type IconName } from "./Icon";
import "./AskCard.css";

/** Each ask's words and the page it opens, kept here so a change lands in one place. `rail` names it on the rail. */
const ASKS: Record<SidebarAsk, { title: string; line: string; button: string; icon: IconName; rail: string; url: URL }> = {
  phone: {
    title: "Now on your phone",
    line: "Answer your employees from anywhere, on iPhone and Android.",
    button: "Get the phone app",
    icon: "mobile",
    rail: "Get the OmegaStar phone app",
    url: new URL("https://abramindustries.com/#omega-star"),
  },
  star: {
    title: "Hey, I'm Futsy",
    line: "I make OmegaStar. It's free and open source so a star on GitHub would be awesome.",
    button: "Star on GitHub",
    icon: "star",
    rail: "Star OmegaStar on GitHub",
    url: new URL("https://github.com/itsfutsy/OmegaStar"),
  },
};
const DISMISS = "No thanks";

/** The sidebar's one-time asks (`asks`), once you have sent enough messages of your own: the first one due shows,
 *  skipping the phone app while a phone is paired. Its button opens its page in your browser; either button answers
 *  it, and it never comes back. One ask a session, so a quick second click can't answer the next one too. It waits
 *  until the update check has answered and while an update is offered, so the sidebar holds one card at a time. On
 *  the rail it is its icon. */
export function AskCard() {
  const { snap } = useOrg();
  const { version, at } = useUpdateCheck();
  const remote = useQuery(() => call("remote_status"), [], ["remote:updated"]);
  const [answered, setAnswered] = useState(false);

  if (answered || !snap || !remote.data || at === null || version) return null;
  const paired = isPaired(remote.data);
  const ask = snap.asks.find((a) => !(a === "phone" && paired));
  if (!ask) return null;
  const { title, line, button, icon, rail, url } = ASKS[ask];
  const answer = () => {
    setAnswered(true);
    call("answer_ask", { ask }).catch((e) => toast(errorMessage(e), "err"));
  };
  const go = () => {
    openWeb(url);
    answer();
  };

  return (
    <>
      <div className={`update ask-card ask-${ask}`} aria-label={rail}>
        <div className="update-title">{title}</div>
        <div className="update-sub">{line}</div>
        <button className="btn btn-sm update-btn ask-btn" onClick={go}><Icon name={icon} size={13} />{button}</button>
        <button className="ask-x" onClick={answer} aria-label={DISMISS} data-tip={DISMISS}><Icon name="close" size={13} /></button>
      </div>
      <button className="update-mini ask-mini" onClick={go} aria-label={rail} data-tip={rail}>
        <Icon name={icon} size={16} />
      </button>
    </>
  );
}
