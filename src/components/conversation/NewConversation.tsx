import { useRef } from "react";
import { call } from "../../api/client";
import type { EmployeeView, NewAttachment } from "../../api/types";
import { firstName } from "../../lib/format";
import { openChat } from "../../lib/router";
import { threadFocus } from "../../lib/threads";
import { Avatar } from "../ui";
import { ChatSurface, type ChatSurfaceHandle } from "./ChatSurface";
import "./Chat.css";

/** What "Teach a new task" puts in the composer, to finish in your own words. */
export const TEACH_PREFIX = "Here’s how I’d like you to handle ";

/** The draft key of an employee's new-conversation composer, so a message can wait in it, such as a hire's first lesson. */
export const newConversationDraft = (employeeId: string): string => `new-conversation:${employeeId}`;

/** A conversation before its first message: who they are, the jobs they keep for you to start from (none until they
 *  have set some), and the message box. What you send starts it and opens it. */
export function NewConversation({ e }: { e: EmployeeView }) {
  const surface = useRef<ChatSurfaceHandle>(null);
  const name = firstName(e.name);
  const starters = e.starters ?? [];
  const start = async (text: string, attachments: NewAttachment[]) => {
    const run = await call("start_task", { employeeId: e.id, text, attachments });
    openChat(e.id, threadFocus(run.id), true);
  };
  return (
    <ChatSurface
      ref={surface} e={e} draftKey={newConversationDraft(e.id)} scrollKey="" pin={false}
      placeholder={`Message ${name}`} unfinished={starters.map((s) => s.text).filter((t) => t.endsWith(" "))} onSend={start}
    >
      <div className="chat-inner">
        <div className="chat-start">
          <div className="chat-start-who">
            <Avatar name={e.name} hue={e.hue} image={e.image} size={48} />
            <div>
              <div className="chat-start-name">{e.name}</div>
              <div className="chat-start-role">{e.title}</div>
            </div>
          </div>
          {starters.length > 0 ? (
            <div>
              <div className="chat-start-sec">Ask {name} to</div>
              <div className="chat-suggest">
                {starters.map((s, i) => <button key={i} className="chat-suggestion" onClick={() => surface.current?.prefill(s.text)}>{s.label}</button>)}
              </div>
            </div>
          ) : null}
        </div>
      </div>
    </ChatSurface>
  );
}
