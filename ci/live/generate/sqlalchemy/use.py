import os
import uuid

from sqlalchemy import create_engine, select
from sqlalchemy.orm import Session

from models import Item, ItemsState, Mood, Plan, Profile, User

url = os.environ["DATABASE_URL"].replace("postgres://", "postgresql+psycopg://")
with Session(create_engine(url)) as db:
    user = User(email="a@b.c", plan=Plan.PRO, tags=["x", "y"])
    db.add(user)
    db.flush()
    assert user.name == "nobody" and user.tags == ["x", "y"], user.name
    db.add(Profile(user_id=user.id, type="t"))
    db.commit()
    profile = db.scalars(select(Profile)).one()
    big: int = profile.big
    assert big == 9007199254740993
    item = Item(id=uuid.uuid4(), owner=user.id, mood=[Mood.SO_SO])
    db.add(item)
    db.commit()
    assert item.state is ItemsState.IN_USE and item.mood == [Mood.SO_SO]
