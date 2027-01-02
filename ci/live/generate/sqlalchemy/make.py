import os

from sqlalchemy import create_engine

from models import Base

url = os.environ["DATABASE_URL"].replace("postgres://", "postgresql+psycopg://")
Base.metadata.create_all(create_engine(url, echo=True))
