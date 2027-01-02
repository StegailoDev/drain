import assert from "node:assert/strict";
import { eq } from "drizzle-orm";
import { drizzle } from "drizzle-orm/node-postgres";
import { type NewUser, items, profiles, users } from "./schema.ts";

const db = drizzle(process.env.DATABASE_URL!);
const row: NewUser = { email: "a@b.c", plan: "pro", tags: ["x", "y"], avatar: Buffer.from("hi") };
const [user] = await db.insert(users).values(row).returning();
assert.ok(user);
assert.equal(typeof user.id, "bigint");
assert.equal(user.name, "nobody");
assert.deepEqual(user.tags, ["x", "y"]);

// More than a number of JavaScript can hold.
const [profile] = await db.insert(profiles).values({ userId: user.id, type: "t" }).returning();
const big: bigint = profile!.big;
assert.equal(big, 9007199254740993n);
await db.update(profiles).set({ big: big + 2n }).where(eq(profiles.userId, user.id));
const [again] = await db.select().from(profiles).where(eq(profiles.userId, user.id));
assert.equal(again!.big, 9007199254740995n);

const [item] = await db.insert(items).values({ id: crypto.randomUUID(), owner: user.id, mood: ["so so"] }).returning();
assert.equal(item!.state, "in use");
assert.deepEqual(item!.mood, ["so so"]);
process.exit(0);
