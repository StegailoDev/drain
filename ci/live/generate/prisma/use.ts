import assert from "node:assert/strict";
import { PrismaPg } from "@prisma/adapter-pg";
import { PrismaClient } from "./generated/prisma/client.ts";

const db = new PrismaClient({ adapter: new PrismaPg({ connectionString: process.env.DATABASE_URL! }) });
const user = await db.user.create({
  data: { email: "a@b.c", plan: "pro", tags: ["x", "y"], profile: { create: { type: "t" } } },
  include: { profile: true },
});
assert.equal(typeof user.id, "bigint");
assert.equal(user.name, "nobody");
assert.deepEqual(user.tags, ["x", "y"]);
// More than a number of JavaScript can hold.
const big: bigint = user.profile!.big;
assert.equal(big, 9007199254740993n);
await db.profile.update({ where: { userId: user.id }, data: { big: big + 2n } });
const again = await db.profile.findUnique({ where: { userId: user.id }, include: { user: true } });
assert.equal(again!.big, 9007199254740995n);
assert.equal(again!.user.email, "a@b.c");

const item = await db.item.create({ data: { id: crypto.randomUUID(), owner: user.id } });
assert.equal(item.state, "in_use");
await db.$disconnect();
