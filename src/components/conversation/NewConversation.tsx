import { useRef } from "react";
import { call } from "../../api/client";
import type { EmployeeView, NewAttachment } from "../../api/types";
import { firstName, relTime, whenInline } from "../../lib/format";
import { openChat, openWork } from "../../lib/router";
import { threadFocus } from "../../lib/threads";
import { Icon } from "../Icon";
import { Avatar } from "../ui";
import { ChatSurface, type ChatSurfaceHandle } from "./ChatSurface";
import "./Chat.css";

/** What "Teach a new task" puts in the composer, to finish in your own words. */
export const TEACH_PREFIX = "Here’s how I’d like you to handle ";
const SUGGESTIONS = [
  "What are you working on, and where do you need me?",
  "Every Friday, send me a short update on what changed and what needs a decision.",
  "For future reports, lead with the decision and put the evidence underneath.",
];

/** The draft key of an employee's new-conversation composer, so a message can wait in it, such as a hire's first lesson. */
export const newConversationDraft = (employeeId: string): string => `new-conversation:${employeeId}`;

/** Where they are now, in a word: working, up next, their next run, or when they last worked. Working opens what they
 *  are working on. */
function Now({ e }: { e: EmployeeView }) {
  const running = e.live.find((r) => r.state === "running");
  if (running) return <button type="button" className="status status-live chat-start-now" onClick={() => openWork(running)} data-tip="See what they're working on">Working</button>;
  if (e.presence === "working") return <span className="status status-live">Working</span>;
  if (e.presence === "queued") return <span className="status status-wait">Up next</span>;
  if (e.presence === "attention") return <span className="status status-attn">Needs you</span>;
  if (e.nextFire) return <span>Next run {whenInline(e.nextFire)}</span>;
  if (e.lastWorkedAt) return <span>Last worked {relTime(e.lastWorkedAt)}</span>;
  return <span>No runs yet</span>;
}

/** A conversation before its first message, as meeting a colleague: who they are and what they are doing now, one
 *  sentence on how conversations work, then three ways to start. What you send starts it and opens it. */
export function NewConversation({ e }: { e: EmployeeView }) {
  const surface = useRef<ChatSurfaceHandle>(null);
  const name = firstName(e.name);
  const start = async (text: string, attachments: NewAttachment[]) => {
    const run = await call("start_task", { employeeId: e.id, text, attachments });
    openChat(e.id, threadFocus(run.id), true);
  };
  return (
    <ChatSurface
      ref={surface} e={e} draftKey={newConversationDraft(e.id)} scrollKey="" pin={false}
      placeholder={`Message ${name}. Teach them something, or ask.`} onSend={start}
    >
      <div className="chat-inner">
        <div className="chat-start">
          <div className="chat-start-who">
            <Avatar name={e.name} hue={e.hue} image={e.image} size={48} />
            <div>
              <div className="chat-start-name">{e.name}</div>
              <div className="chat-start-role">{e.title} · <Now e={e} /></div>
            </div>
          </div>
          <p className="chat-start-note">
            Describe the result you want. {name} saves repeatable steps as skills and uses your feedback to improve them.
          </p>
          <div>
            <div className="chat-start-sec">Start with</div>
            <div className="chat-suggest">
              {SUGGESTIONS.map((s) => (
                <button key={s} className="chat-suggestion" onClick={() => surface.current?.prefill(s)}>
                  <Icon name="chat" size={14} /><span className="grow">{s}</span><Icon name="arrowRight" size={13} />
                </button>
              ))}
            </div>
          </div>
        </div>
      </div>
    </ChatSurface>
  );
}
